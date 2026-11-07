//! 主线程看门狗：卡死时留下「卡在哪一步」的证据，必要时自动重启进程。
//!
//! ## 为什么需要它
//! 2026-11-07 的一次卡死：所有窗口（主窗口 / 悬浮窗 / 边缘灯带 / 托盘）一起僵死，
//! 日志在卡死前一行之后彻底断流，Windows 既没写 `Application Hang` 也没留 WER 报告，
//! 机器上又没有调试器——线程栈取不到，根因只能靠猜。根因可以靠「是否复现 + 卡在哪」
//! 反推，但前提是下一次卡死时得有记录。本模块补的就是这两件事：
//!
//! 1. `[enter_op]`：主线程上每段可能慢的闭包进出各记一次名字，卡死时能点名它；
//! 2. `[spawn]`：后台线程每 `[TICK]` 往主线程投一次心跳回调。主线程消息泵若不再转
//!    （被阻塞，或陷在某个长同步调用里），回调就落不了地；连续 `[STALL_TICKS]` 拍
//!    没落地即判「主线程无响应」并记 warn，继续无响应到 `[RESTART_AFTER]` 就自动重启。
//!
//! ## 为什么用「投心跳」而不是 Win32 探活
//! `SendMessageTimeout` 只能证明窗口线程的队列在应答：线程被阻塞在**同步调用内部**
//! 时它同样超时，却拿不到「卡在哪个操作」。心跳回调本身就在主线程消息泵上执行，
//! 落地即证明泵在转；落不了地时读一眼当前操作名（`[current_op]`），一条日志就够定位。
//!
//! ## 自动重启的边界
//! - 启动后头 `[STARTUP_GRACE]` 内不重启：早期启动卡在单实例握手是**另一种**已知故障
//!   （见 lib.rs 里单实例插件的注释），重启只会把它变成死循环，那种情况只记日志；
//! - 两次重启间隔不短于 `[RESTART_COOLDOWN]`，靠落盘标记 `watchdog-restart.txt` 判定
//!   ——重启后是新进程，进程内的计时带不过去；
//! - 主线程卡死时 `AppHandle::exit` 投不到（它也要走主线程消息泵），只能
//!   `std::process::exit`。配置落盘是 tmp + rename（见 bark-core 的 `BarkConfig::save`），
//!   硬退不会写出半个 config.json；丢的最多是尚未落盘的悬浮窗拖拽位置。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::AppHandle;

use crate::state::lock;

/// 心跳间隔
const TICK: Duration = Duration::from_secs(5);
/// 连续丢几拍判「无响应」：15s 远超任何正常操作（建窗、切背景、拖拽收尾都在 1s 内）
const STALL_TICKS: u64 = 3;
/// 无响应持续多久自动重启
const RESTART_AFTER: Duration = Duration::from_secs(60);
/// 两次自动重启的最小间隔（见模块注释：防止启动期故障变成重启死循环）
const RESTART_COOLDOWN: Duration = Duration::from_secs(600);
/// 启动宽限期：这段时间内的无响应不触发重启
const STARTUP_GRACE: Duration = Duration::from_secs(120);
/// 重启标记文件名（落在配置目录，与 config.json 同级）
const MARKER: &str = "watchdog-restart.txt";

/// 主线程心跳：看门狗投的回调每执行一次 +1
static BEAT: AtomicU64 = AtomicU64::new(0);

/// 当前（最外层）主线程操作名 + 起始时刻；[OpGuard] 析构时还原为外层值
static CURRENT_OP: Mutex<Option<(&'static str, Instant)>> = Mutex::new(None);

/// 主线程操作标记：进了作用域就登记名字，出作用域还原上一层。
///
/// 用法是把守卫绑到一个活得够久的名字上（`let _op = enter_op("widget::sync");`），
/// 别写成 `let _ = ...`——那样守卫立刻析构，标记等于没记。
pub struct OpGuard {
    prev: Option<(&'static str, Instant)>,
}

impl Drop for OpGuard {
    fn drop(&mut self) {
        *lock(&CURRENT_OP) = self.prev;
    }
}

/// 登记「主线程正在做 label」。可嵌套：内层标记在外层作用域结束时自动还原外层。
pub fn enter_op(label: &'static str) -> OpGuard {
    let mut cur = lock(&CURRENT_OP);
    let prev = *cur;
    *cur = Some((label, Instant::now()));
    drop(cur);
    OpGuard { prev }
}

/// 当前操作名 + 已执行时长，供日志使用
fn current_op() -> String {
    match *lock(&CURRENT_OP) {
        Some((label, at)) => format!("{label}（已执行 {} 秒）", at.elapsed().as_secs()),
        // 没有登记中的操作也没关系：说明卡在框架自己的同步调用里
        None => "消息泵本身（没有登记中的操作 → 卡在框架内部调用里）".to_string(),
    }
}

/// 启动看门狗线程（`setup` 里尽早调用一次）
pub fn spawn(app: AppHandle) {
    let started = Instant::now();
    let auto_restart = !restarted_recently();
    if !auto_restart {
        // 刚重启过又卡：多半是启动期故障，这一轮只记录不重启，把证据留给日志
        tracing::info!(
            "看门狗：{} 秒内刚自动重启过，本轮只记录不重启",
            RESTART_COOLDOWN.as_secs()
        );
    }
    // 日志里留一行「已开机」，否则看门狗只在不正常时才说话，用户无法确认它在跑
    if auto_restart {
        tracing::info!(
            "主线程看门狗已启动（每 {:?} 心跳一次，连续 {} 拍无响应即记日志；卡死超过 {} 秒自动重启）",
            TICK,
            STALL_TICKS,
            RESTART_AFTER.as_secs()
        );
    } else {
        tracing::info!(
            "主线程看门狗已启动（每 {:?} 心跳一次，连续 {} 拍无响应即记日志；刚重启过，本轮不自动重启）",
            TICK,
            STALL_TICKS
        );
    }
    let spawned = std::thread::Builder::new()
        .name("main-watchdog".to_string())
        .spawn(move || run(app, started, auto_restart));
    if let Err(e) = spawned {
        tracing::warn!("看门狗线程启动失败，卡死将没有任何记录: {e}");
    }
}

fn run(app: AppHandle, started: Instant, auto_restart: bool) {
    let mut missed: u64 = 0;
    let mut stall_since: Option<Instant> = None;
    let mut last_report: u64 = 0;
    loop {
        let before = BEAT.load(Ordering::Relaxed);
        // 投递失败 = 主线程的事件循环已经关了（应用正在退出），监控到此为止
        if app
            .clone()
            .run_on_main_thread(|| {
                BEAT.fetch_add(1, Ordering::Relaxed);
            })
            .is_err()
        {
            tracing::debug!("看门狗：主线程投递通道已关闭（应用退出），停止监控");
            return;
        }
        std::thread::sleep(TICK);

        if BEAT.load(Ordering::Relaxed) != before {
            if missed >= STALL_TICKS {
                tracing::info!("看门狗：主线程恢复响应（此前连续 {missed} 拍无响应）");
            }
            missed = 0;
            stall_since = None;
            last_report = 0;
            continue;
        }

        missed += 1;
        let since = *stall_since.get_or_insert_with(Instant::now);
        let stalled = since.elapsed();
        // 只在跨过判定线时记，之后每分钟续一条：既不刷屏，又能看出卡了多久
        if missed == STALL_TICKS {
            tracing::warn!(
                "看门狗：主线程 {} 秒没有响应，停在 {}",
                stalled.as_secs(),
                current_op()
            );
            last_report = missed;
        } else if missed > STALL_TICKS && missed - last_report >= 12 {
            tracing::warn!(
                "看门狗：主线程仍无响应（累计 {} 秒），停在 {}",
                stalled.as_secs(),
                current_op()
            );
            last_report = missed;
        }

        if auto_restart && started.elapsed() >= STARTUP_GRACE && stalled >= RESTART_AFTER {
            restart(stalled);
        }
    }
}

/// 拉起新进程并硬退当前进程。调用后不返回（`process::exit`）。
fn restart(stalled: Duration) -> ! {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            tracing::error!(
                "看门狗：主线程已无响应 {} 秒，但取不到自身路径（{e}），无法自动重启，停在 {}",
                stalled.as_secs(),
                current_op()
            );
            // 取不到路径就只能干等：进程还在，用户仍可手动杀
            loop {
                std::thread::sleep(Duration::from_secs(60));
            }
        }
    };
    write_marker();
    tracing::error!(
        "看门狗：主线程已无响应 {} 秒（停在 {}），自动重启 {}",
        stalled.as_secs(),
        current_op(),
        exe.display()
    );
    // 先等旧进程退干净再拉起：单实例插件在新进程里会探测旧实例，旧进程还没退出时
    // 新进程会卡在早期启动（实测见过：5~7 线程、0 CPU、日志零新增、无 webview2 子进程）。
    // 用 ping 当 sleep（cmd 里不依赖 timeout.exe 是否存在）。
    let line = format!("ping -n 4 127.0.0.1 >nul & start \"\" \"{}\"", exe.display());
    if let Err(e) = std::process::Command::new("cmd").args(["/C", &line]).spawn() {
        tracing::error!("看门狗：拉起新进程失败: {e}");
    }
    std::process::exit(0);
}

fn marker_path() -> Option<std::path::PathBuf> {
    bark_core::BarkConfig::dir().ok().map(|d| d.join(MARKER))
}

fn write_marker() {
    let Some(p) = marker_path() else { return };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    if let Err(e) = std::fs::write(&p, now.to_string()) {
        tracing::warn!("看门狗：重启标记写入失败（下次可能又重启一遍）: {e}");
    }
}

/// 最近一次自动重启是否还在冷却期内
fn restarted_recently() -> bool {
    let Some(p) = marker_path() else { return false };
    let Ok(body) = std::fs::read_to_string(&p) else { return false };
    let Ok(at) = body.trim().parse::<u128>() else { return false };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(u128::MAX);
    if now <= at {
        return false;
    }
    let elapsed = Duration::from_millis((now - at).min(u64::MAX as u128) as u64);
    elapsed < RESTART_COOLDOWN
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只在测试里用：断言嵌套登记还原正确（生产代码只关心 `current_op` 的格式化输出）
    fn current_op_label() -> Option<&'static str> {
        lock(&CURRENT_OP).map(|(label, _)| label)
    }

    /// 嵌套登记必须还原外层：否则「widget::create 卡住」退出后标记会一直停在 create 上，
    /// 下一次卡死就点错名
    #[test]
    fn op_marker_nests_and_restores() {
        assert_eq!(current_op_label(), None, "初始没有登记中的操作");
        {
            let _outer = enter_op("outer");
            assert_eq!(current_op_label(), Some("outer"));
            {
                let _inner = enter_op("inner");
                assert_eq!(current_op_label(), Some("inner"));
            }
            assert_eq!(current_op_label(), Some("outer"), "内层退出后回到外层");
        }
        assert_eq!(current_op_label(), None, "全部退出后回到无操作");
    }
}
