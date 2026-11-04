//! 点悬浮窗行内的 agent 图标 → 把这个 agent 的桌面窗口提到前台。
//!
//! **只做到窗口级，不跳会话**：调研过三家桌面端的深链，只有 Codex 支持会话级
//! （`codex://threads/<id>`）；ZCode 只能到「打开这个工程」，dsh 只认 `dsh://open`
//! 提窗口。与其做半套「有时跳有时不跳」，不如统一成「把那个应用的窗口端到前面」——
//! 到了跟前再点一下会话，行为一致，也不用替每个 agent 维护一套深链。
//!
//! 认窗口走三步，顺序固定：
//! 1. 按进程可执行文件名（`AGENT_EXES`）找**可见**窗口。最准，但各家的安装名五花八门；
//! 2. 退一步按窗口标题里含 agent 显示名（"Codex" / "DeepSeekRuntime" …）。
//!    第 1 步漏配时，至少不会把「明明开着的应用」报成「没启动」；
//! 3. 再退一步按可执行文件名找**不可见**窗口（最小化到托盘 / 藏在后台的宿主窗），
//!    把它 SW_SHOW 出来再提。第 2 步只在可见窗口上做：隐藏的工具窗标题里常带应用名
//!    （"…Tray"、"GDI+ Window (…)"),拿它匹配等于把用户根本看不见的窗亮出来。
//!
//! 「没启动」与「在运行但没有窗口」分开报，判据是**进程有没有挂着顶层窗口**：
//! 只看进程名会把 `codex.exe app-server` 这类命令行进程算成「应用开着」（实测就是这么
//! 误导用户的），而这种进程根本没有 GUI 窗口可提。
//!
//! Store（MSIX）应用没法「按路径拉起」：它们靠 AUMID 激活，见 `AGENT_APPX`
//! 与 `launch_appx`。默认不启动（配置项 launch_when_missing）。
//!
//! 手写 Win32 extern 而不引 windows crate：与本仓 glow.rs 同款做法，
//! 为了「枚举窗口 + 提前台」拉一整套 windows-sys 进来不值当。

use bark_core::AgentKind;

/// agent id → 可能的可执行文件名（小写；进程名比较不区分大小写）。
///
/// 名字取自本机实测的安装目录（Codex++\codex-plus-plus.exe、DeepSeekRuntime\
/// DeepSeekRuntime.exe、ZCode\ZCode.exe、Trae CN / Qoder CN / cursor …）
/// 加各家的常见发行名。漏了就往这一行补——补错只是白列一项，不会误伤别的 agent。
const AGENT_EXES: &[(&str, &[&str])] = &[
    ("claude-code", &["claude.exe"]),
    ("trae-code", &["trae cn.exe", "trae.exe"]),
    ("codebuddy", &["codebuddy.exe", "codebuddy cn.exe"]),
    ("qoder", &["qoder cn.exe", "qoder.exe"]),
    // Codex 有三个壳，名字完全不同：
    //   Store 桌面版 → 包内可执行文件是 **ChatGPT.exe**（exe 名不叫 Codex！）
    //   Codex++（Tauri 壳）→ codex-plus-plus.exe
    //   命令行版 codex.exe → 没有窗口，只用来解释「进程在跑却没窗口」
    ("codex", &["chatgpt.exe", "codex-plus-plus.exe", "codex.exe"]),
    ("zcode", &["zcode.exe"]),
    ("opencode", &["opencode.exe"]),
    ("dsh", &["deepseekruntime.exe"]),
    ("trae-work", &["trae work cn.exe", "trae work.exe", "trae solo cn.exe"]),
    ("workbuddy", &["workbuddy.exe"]),
    ("gemini-cli", &[]),
    ("qwen-code", &[]),
    ("droid", &[]),
    ("grok", &[]),
    ("cursor", &["cursor.exe"]),
    ("copilot-cli", &[]),
    ("antigravity", &["antigravity.exe"]),
    ("kimi-code", &["kimi.exe", "kimi code.exe"]),
    ("kimi-work", &["kimi work.exe"]),
    ("doubao-work", &["doubao.exe", "doubao work.exe"]),
];

/// agent id → Store（MSIX）包的应用标识 `<PackageFamilyName>!<AppId>`。
///
/// 打包应用没有可以可靠直接执行的 exe 路径（Program Files\WindowsApps 里那层目录带
/// 版本号和哈希，且执行受包标识约束），唯一的正规入口就是 AUMID：
/// `explorer.exe shell:AppsFolder\<AUMID>`。名字取自本机实测
/// （`Get-StartApps` → "ChatGPT => OpenAI.Codex_2p2nqsd0c76g0!App"）。
const AGENT_APPX: &[(&str, &str)] = &[("codex", "OpenAI.Codex_2p2nqsd0c76g0!App")];

/// 把某个 agent 的窗口提到前台。`agent_id` 是 AgentKind 的 id（widget.ts 的 data-agent）。
///
/// 返回的 Err 文案会被前端原样浮在那一行上，所以要写成给人看的话。
pub fn activate(agent_id: &str, launch: bool) -> Result<(), String> {
    let label: &'static str = AgentKind::from_id(agent_id).map(|k| k.display_name()).unwrap_or("这个 agent");
    let exes: &'static [&'static str] = AGENT_EXES
        .iter()
        .find(|(id, _)| *id == agent_id)
        .map(|(_, exes)| *exes)
        .unwrap_or(&[]);
    let appx: Option<&'static str> = AGENT_APPX.iter().find(|(id, _)| *id == agent_id).map(|(_, aumid)| *aumid);
    imp::activate(label, exes, appx, launch)
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;

    /// 窗口句柄（HWND）/ 内核句柄：都按机器字长的整数传，
    /// 省得为了个不透明指针引 windows crate。
    type Hwnd = isize;
    type Handle = isize;

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    /// GetAncestor：取「根属主窗口」。一个应用常有好几个顶层窗口（工具栏、隐藏的宿主窗），
    /// 只认根属主，避免把某个附属小窗提到前台
    const GA_ROOTOWNER: u32 = 2;
    const SW_RESTORE: i32 = 9;
    const SW_SHOW: i32 = 5;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(cb: Option<unsafe extern "system" fn(Hwnd, isize) -> i32>, lparam: isize) -> i32;
        fn IsWindowVisible(hwnd: Hwnd) -> i32;
        fn IsIconic(hwnd: Hwnd) -> i32;
        fn GetWindowTextLengthW(hwnd: Hwnd) -> i32;
        fn GetWindowTextW(hwnd: Hwnd, buf: *mut u16, max: i32) -> i32;
        fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
        fn GetAncestor(hwnd: Hwnd, flags: u32) -> Hwnd;
        fn GetForegroundWindow() -> Hwnd;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        fn BringWindowToTop(hwnd: Hwnd) -> i32;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn AttachThreadInput(attach: u32, attach_to: u32, yes: i32) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn QueryFullProcessImageNameW(process: Handle, flags: u32, buf: *mut u16, size: *mut u32) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetCurrentThreadId() -> u32;
    }

    /// 进程 pid → 可执行文件名（小写，不含目录）。拿不到（已退出 / 权限不够）就是 None。
    fn exe_name(pid: u32) -> Option<String> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle == 0 {
                return None;
            }
            let mut buf = [0u16; 1024];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size);
            CloseHandle(handle);
            if ok == 0 {
                return None;
            }
            let path = String::from_utf16_lossy(&buf[..size as usize]);
            // 手动按两种分隔符切：rsplit(['\\', '/']) 要较新的 Pattern 实现
            path.rsplit(|c| c == '\\' || c == '/').next().map(|s| s.to_ascii_lowercase())
        }
    }

    fn window_title(hwnd: Hwnd) -> String {
        unsafe {
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; len as usize + 1];
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if n <= 0 {
                return String::new();
            }
            String::from_utf16_lossy(&buf[..n as usize])
        }
    }

    /// 一趟 EnumWindows 的扫描结果（分组见模块注释的「认窗口走三步」）。
    struct Scan {
        /// 可见、有标题、按 exe 命中的顶层窗口，Z 序（第一个 = 最上面那个）
        visible_exe: Vec<Hwnd>,
        /// 可见、有标题、按标题命中的（exe 名单漏配时的兜底）
        visible_title: Vec<Hwnd>,
        /// 不可见但确实属于该 exe 的顶层窗口（托盘 / 藏在后台）：亮出来再提
        hidden_exe: Vec<Hwnd>,
        /// 该 exe 的进程是否挂着顶层窗口 —— 用来区分「没启动」与「在跑但没窗口」
        owns_window: bool,
    }

    impl Scan {
        /// 最该提上来那个窗口：先可见 + 按 exe，再按标题，最后才是隐藏窗
        fn best(&self) -> Option<Hwnd> {
            self.visible_exe.first().or_else(|| self.visible_title.first()).copied()
        }
    }

    /// EnumWindows 的上下文
    struct Ctx {
        exes: &'static [&'static str],
        /// agent 显示名（标题兜底用）
        label: &'static str,
        scan: Scan,
        /// pid → exe 名（同一个应用常有好几个顶层窗口，别重复开进程查）
        names: HashMap<u32, Option<String>>,
    }

    unsafe extern "system" fn enum_cb(hwnd: Hwnd, lparam: isize) -> i32 {
        let ctx = &mut *(lparam as *mut Ctx);
        let Ctx { exes, label, scan, names } = ctx;
        // 只认根属主窗口：一个应用常有好几个顶层窗口（工具栏、隐藏的宿主窗），
        // 提附属小窗等于什么都没做
        if GetAncestor(hwnd, GA_ROOTOWNER) != hwnd {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return 1;
        }
        let visible = IsWindowVisible(hwnd) != 0;
        // 没有标题的窗口是工具窗 / 隐藏宿主（用户认的是标题）
        let titled = GetWindowTextLengthW(hwnd) > 0;
        let name = names.entry(pid).or_insert_with(|| exe_name(pid));
        if let Some(name) = name.as_deref() {
            if exes.contains(&name) {
                // 挂着窗口就是「应用开着」——哪怕没标题、看不见
                scan.owns_window = true;
                if titled {
                    if visible {
                        scan.visible_exe.push(hwnd);
                    } else {
                        scan.hidden_exe.push(hwnd);
                    }
                }
            }
        }
        // 标题兜底只在可见窗口上做：隐藏的工具窗标题里常带应用名（"…Tray"），
        // 拿它匹配等于把用户根本看不见的窗亮出来
        if visible && titled && !label.is_empty() {
            let title = window_title(hwnd).to_lowercase();
            if title.contains(&label.to_lowercase()) {
                scan.visible_title.push(hwnd);
            }
        }
        1
    }

    /// 把一个窗口端到前台。失败的理由只有一种：系统不给（前台锁）。
    fn focus(hwnd: Hwnd) -> Result<(), &'static str> {
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            if SetForegroundWindow(hwnd) != 0 {
                return Ok(());
            }
            // 前台锁：Windows 不让后台进程抢前台，除非把自己的输入队列挂到当前前台
            // 线程上——挂上之后再设，是这事的标准绕法。用完立刻解挂，不然后台线程
            // 会和前台窗口共享输入状态（键盘消息错乱）。
            let fg = GetForegroundWindow();
            let fg_tid = if fg != 0 { GetWindowThreadProcessId(fg, std::ptr::null_mut()) } else { 0 };
            let me = GetCurrentThreadId();
            if fg_tid != 0 && fg_tid != me && AttachThreadInput(me, fg_tid, 1) != 0 {
                BringWindowToTop(hwnd);
                let ok = SetForegroundWindow(hwnd) != 0;
                AttachThreadInput(me, fg_tid, 0);
                if ok {
                    return Ok(());
                }
            }
            // 最后再试一次：先亮出来再提（有些最小化 / 隐藏的窗口要这么走才肯上来）
            ShowWindow(hwnd, SW_SHOW);
            BringWindowToTop(hwnd);
            if SetForegroundWindow(hwnd) != 0 { Ok(()) } else { Err("系统不给切前台（再点一下试试）") }
        }
    }

    /// 扫一遍桌面上的顶层窗口（含不可见的）。
    fn scan_windows(label: &'static str, exes: &'static [&'static str]) -> Scan {
        let mut ctx = Ctx {
            exes,
            label,
            scan: Scan { visible_exe: Vec::new(), visible_title: Vec::new(), hidden_exe: Vec::new(), owns_window: false },
            names: HashMap::new(),
        };
        unsafe {
            EnumWindows(Some(enum_cb), &mut ctx as *mut Ctx as isize);
        }
        ctx.scan
    }

    /// 用 AUMID 启动 Store（MSIX）应用：explorer.exe 会把 shell:AppsFolder\<AUMID>
    /// 交给外壳激活器。explorer 自身瞬间返回（真正的启动由外壳进程完成），
    /// 所以启动完还要轮询等窗口。
    fn launch_appx(aumid: &str) -> Result<(), String> {
        let explorer = std::env::var("SystemRoot")
            .map(|root| format!("{root}\\explorer.exe"))
            .unwrap_or_else(|_| "explorer.exe".to_string());
        // 不要 .output()：那会等 explorer 退出（它要几毫秒，且我们不需要它的输出）
        std::process::Command::new(explorer)
            .arg(format!("shell:AppsFolder\\{aumid}"))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("启动失败：{e}"))
    }

    pub fn activate(
        label: &'static str,
        exes: &'static [&'static str],
        appx: Option<&'static str>,
        launch: bool,
    ) -> Result<(), String> {
        let scan = scan_windows(label, exes);
        // 先 exe，再标题；同一个应用有多个窗口时取 Z 序最上面的那个
        if let Some(hwnd) = scan.best() {
            return focus(hwnd).map_err(|e| format!("{label}：{e}"));
        }
        // 只剩隐藏窗口（最小化到托盘 / 宿主窗在后台）：先亮出来再提
        if let Some(hwnd) = scan.hidden_exe.first().copied() {
            unsafe {
                ShowWindow(hwnd, SW_SHOW);
            }
            return focus(hwnd).map_err(|e| format!("{label}：{e}"));
        }
        // 进程挂着窗口却一个都提不上来（虚拟桌面、权限）：别误导成「没启动」
        if scan.owns_window {
            return Err(format!("{label} 在运行，但没找到窗口"));
        }
        // 应用没开：按需启动（默认关）。启动完轮询等窗口，等到就顺手提到前台
        if launch {
            if let Some(aumid) = appx {
                launch_appx(aumid)?;
                // 冷启动 Electron 要几秒；每 250ms 扫一次，最多 6 秒
                for _ in 0..24 {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    if let Some(hwnd) = scan_windows(label, exes).best() {
                        let _ = focus(hwnd); // 提不上前台也不算失败：窗口已经开了
                        return Ok(());
                    }
                }
                return Err(format!("{label}：已经发起启动，但 6 秒内没等到窗口"));
            }
        }
        Err(format!("{label} 没启动"))
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn activate(label: &'static str, _exes: &'static [&'static str]) -> Result<(), String> {
        Err(format!("{label}：切窗口只在 Windows 上可用"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_table_covers_known_agent_ids() {
        // 表里的 id 必须都能被 AgentKind 认出来：写错一个字母，那一行就永远命中不了
        for (id, _) in AGENT_EXES {
            assert!(AgentKind::from_id(id).is_some(), "未知 agent id: {id}");
        }
    }

    #[test]
    fn appx_table_is_well_formed() {
        // AUMID 必须写成 <PackageFamilyName>!<AppId>，写错一个字符就激活不了，
        // 而且失败是静默的（explorer 不报错），所以在这里卡一道
        for (id, aumid) in AGENT_APPX {
            assert!(AgentKind::from_id(id).is_some(), "未知 agent id: {id}");
            let (pfn, app) = aumid.split_once('!').expect("AUMID 必须含 '!'");
            assert!(!pfn.is_empty() && !app.is_empty(), "AUMID 不完整: {aumid}");
        }
    }

    #[test]
    fn every_agent_listed_once() {
        for kind in AgentKind::ALL {
            let hits = AGENT_EXES.iter().filter(|(id, _)| *id == kind.id()).count();
            assert_eq!(hits, 1, "{} 在 AGENT_EXES 里出现了 {hits} 次", kind.id());
        }
    }
}
