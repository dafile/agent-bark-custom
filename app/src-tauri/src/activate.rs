//! 点悬浮窗行内的 agent 图标 → 把这个 agent 的桌面窗口提到前台。
//!
//! **只做到窗口级，不跳会话**：调研过三家桌面端的深链，只有 Codex 支持会话级
//! （`codex://threads/<id>`）；ZCode 只能到「打开这个工程」，dsh 只认 `dsh://open`
//! 提窗口。与其做半套「有时跳有时不跳」，不如统一成「把那个应用的窗口端到前面」——
//! 到了跟前再点一下会话，行为一致，也不用替每个 agent 维护一套深链。
//!
//! 认窗口走两步，顺序固定：
//! 1. 按进程可执行文件名（`AGENT_EXES`）。最准，但各家的安装名五花八门，只能列常见的；
//! 2. 退一步按窗口标题里含 agent 显示名（"Codex" / "DeepSeekRuntime" …）。
//!    第 1 步漏配时，至少不会把「明明开着的应用」报成「没启动」。
//!
//! 「没启动」与「在运行但没有窗口」分开报（后者：CLI 跑在终端里、只剩托盘图标）——
//! 这两种情况下用户要做的事不一样，一句「没启动」会把人带偏。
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
    // codex 桌面版是 Store 包（没有固定 exe 名，靠标题兜底）；Codex++ 是 Tauri 壳
    ("codex", &["codex.exe", "codex-plus-plus.exe"]),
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

/// 把某个 agent 的窗口提到前台。`agent_id` 是 AgentKind 的 id（widget.ts 的 data-agent）。
///
/// 返回的 Err 文案会被前端原样浮在那一行上，所以要写成给人看的话。
pub fn activate(agent_id: &str) -> Result<(), String> {
    let label: &'static str = AgentKind::from_id(agent_id).map(|k| k.display_name()).unwrap_or("这个 agent");
    let exes: &'static [&'static str] = AGENT_EXES
        .iter()
        .find(|(id, _)| *id == agent_id)
        .map(|(_, exes)| *exes)
        .unwrap_or(&[]);
    imp::activate(label, exes)
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;

    /// 窗口句柄（HWND）/ 内核句柄：都按机器字长的整数传，
    /// 省得为了个不透明指针引 windows crate。
    type Hwnd = isize;
    type Handle = isize;

    const INVALID_HANDLE_VALUE: Handle = -1;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    /// GetAncestor：取「根属主窗口」。一个应用常有好几个顶层窗口（工具栏、隐藏的宿主窗），
    /// 只认根属主，避免把某个附属小窗提到前台
    const GA_ROOTOWNER: u32 = 2;
    const SW_RESTORE: i32 = 9;
    const SW_SHOW: i32 = 5;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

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
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snap: Handle, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snap: Handle, entry: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn QueryFullProcessImageNameW(process: Handle, flags: u32, buf: *mut u16, size: *mut u32) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetCurrentThreadId() -> u32;
    }

    fn wide_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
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

    /// 当前所有进程的可执行文件名（小写）。只用来回答「它到底启没启动」。
    fn running_exes() -> Vec<String> {
        let mut out = Vec::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return out;
            }
            let mut entry: ProcessEntry32W = std::mem::zeroed();
            entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    out.push(wide_to_string(&entry.sz_exe_file).to_ascii_lowercase());
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        out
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

    /// EnumWindows 的上下文：一趟遍历同时收「按 exe 命中」和「按标题命中」两组窗口。
    struct Ctx {
        exes: &'static [&'static str],
        /// agent 显示名（标题兜底用）
        label: &'static str,
        /// 按 exe 命中的顶层窗口，Z 序（第一个 = 最上面那个）
        by_exe: Vec<Hwnd>,
        by_title: Vec<Hwnd>,
        /// pid → exe 名（同一个应用常有好几个顶层窗口，别重复开进程查）
        names: HashMap<u32, Option<String>>,
    }

    unsafe extern "system" fn enum_cb(hwnd: Hwnd, lparam: isize) -> i32 {
        let ctx = &mut *(lparam as *mut Ctx);
        let Ctx { exes, label, by_exe, by_title, names } = ctx;
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        // 没有标题的窗口是工具窗 / 隐藏宿主（标题就在任务栏上，用户认的是标题）
        if GetWindowTextLengthW(hwnd) <= 0 {
            return 1;
        }
        if GetAncestor(hwnd, GA_ROOTOWNER) != hwnd {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return 1;
        }
        let name = names.entry(pid).or_insert_with(|| exe_name(pid));
        if let Some(name) = name.as_deref() {
            if exes.contains(&name) {
                by_exe.push(hwnd);
                return 1;
            }
        }
        // 标题兜底：exe 名没配到（或配错）时才可能被用到，见 activate()
        let title = window_title(hwnd).to_lowercase();
        if !label.is_empty() && title.contains(&label.to_lowercase()) {
            by_title.push(hwnd);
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

    pub fn activate(label: &'static str, exes: &'static [&'static str]) -> Result<(), String> {
        let mut ctx = Ctx { exes, label, by_exe: Vec::new(), by_title: Vec::new(), names: HashMap::new() };
        unsafe {
            EnumWindows(Some(enum_cb), &mut ctx as *mut Ctx as isize);
        }
        // 先 exe，再标题；同一个应用有多个窗口时取 Z 序最上面的那个
        let target = ctx.by_exe.first().or_else(|| ctx.by_title.first()).copied();
        let Some(hwnd) = target else {
            // 分清「压根没跑」和「在跑但没有窗口」：后者按 exe 名能查到进程
            let running = running_exes();
            if exes.iter().any(|e| running.iter().any(|r| r == e)) {
                return Err(format!("{label} 在运行，但没找到窗口"));
            }
            return Err(format!("{label} 没启动"));
        };
        focus(hwnd).map_err(|e| format!("{label}：{e}"))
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
    fn every_agent_listed_once() {
        for kind in AgentKind::ALL {
            let hits = AGENT_EXES.iter().filter(|(id, _)| *id == kind.id()).count();
            assert_eq!(hits, 1, "{} 在 AGENT_EXES 里出现了 {hits} 次", kind.id());
        }
    }
}
