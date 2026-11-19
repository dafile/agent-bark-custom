//! 点悬浮窗行内的 agent 图标 → 把这个 agent 的桌面窗口提到前台。
//!
//! **只做到窗口级，不跳会话**：调研过三家桌面端的深链，只有 Codex 支持会话级
//! （codex://threads/<id>）；ZCode 只能到「打开这个工程」，dsh 只认 dsh://open
//! 提窗口。与其做半套「有时跳有时不跳」，不如统一成「把那个应用的窗口端到前面」——
//! 到了跟前再点一下会话，行为一致，也不用替每个 agent 维护一套深链。
//!
//! 认窗口走三步，顺序固定：
//! 1. 按进程可执行文件名（AGENT_EXES）找**可见**窗口。最准，但各家的安装名五花八门；
//! 2. 退一步按窗口标题里含 agent 显示名（"Codex" / "DeepSeekRuntime" …）。
//!    第 1 步漏配时，至少不会把「明明开着的应用」报成「没启动」；
//! 3. 再退一步按可执行文件名找**不可见**窗口（最小化到托盘 / 藏在后台的宿主窗），
//!    把它 SW_SHOW 出来再提。第 2 步只在可见窗口上做：隐藏的工具窗标题里常带应用名
//!    （"…Tray"、"GDI+ Window (…)"），拿它匹配等于把用户根本看不见的窗亮出来。
//!
//! **覆盖层窗要排掉**：ChatGPT 桌面版（Store 版）除了主窗口还挂着一个
//! WS_EX_TOOLWINDOW + WS_EX_TRANSPARENT 的透明浮层（同样叫 "ChatGPT"，同样
//! IsWindowVisible）。它是 Z 序最上面的，先到先得就会选中它：SetForegroundWindow
//! 照样返回成功，桌面却什么都不会变——实测用户点图标「毫无反应」就是这么来的。
//! 判据见 is_overlay_style：带 TOOLWINDOW / TRANSPARENT / NOACTIVATE 的顶层窗口
//! 先放一边，真没别的窗口了才退回去用它。
//!
//! 「没启动」与「在运行但没有窗口」分开报，判据是**进程有没有挂着像样的顶层窗口**：
//! 只看进程名会把 codex.exe app-server 这类命令行进程算成「应用开着」（实测就是这么
//! 误导用户的），而这种进程根本没有 GUI 窗口可提。
//!
//! **不负责启动应用**：用户明确不需要这个副作用（点一下冒出个应用），所以这里只切窗口，
//! 没开就如实报「没启动」。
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

/// 标题兜底用的**额外**别名（`display_name` 之外，小写）。
///
/// 为什么需要：Store 版 Codex 的窗口标题写的是 "ChatGPT"，而它的 exe 名单里
/// `chatgpt.exe` 在 MSIX 打包进程上常常查不到名字——同一台机器上激活
/// DeepSeekRuntime 时实测就是「可见exe窗=0 标题命中=1」。exe 与标题两条路同时落空，
/// 用户点图标收到的回执就成了「Codex 没启动」，可窗口明明开着。
const AGENT_TITLE_ALIASES: &[(&str, &[&str])] = &[("codex", &["chatgpt"])];

/// 某个 agent 的标题别名（没有就是空表）。
pub fn title_aliases(agent_id: &str) -> &'static [&'static str] {
    AGENT_TITLE_ALIASES
        .iter()
        .find(|(id, _)| *id == agent_id)
        .map(|(_, v)| *v)
        .unwrap_or(&[])
}

/// 把某个 agent 的窗口提到前台。agent_id 是 AgentKind 的 id（widget.ts 的 data-agent）。
///
/// 返回的 Err 文案会被前端原样浮在那一行上，所以要写成给人看的话。
pub fn activate(agent_id: &str) -> Result<(), String> {
    let label: &'static str = AgentKind::from_id(agent_id).map(|k| k.display_name()).unwrap_or("这个 agent");
    let exes: &'static [&'static str] = AGENT_EXES
        .iter()
        .find(|(id, _)| *id == agent_id)
        .map(|(_, exes)| *exes)
        .unwrap_or(&[]);
    imp::activate(label, exes, title_aliases(agent_id))
}

/// 这个 agent 此刻还算「开着」吗——判据是**有没有顶层窗口**，不是进程在不在。
///
/// 最初这里只看进程名，结果在用户的机器上完全判不了死：
/// Store 版 ChatGPT 关掉窗口后仍常驻十几个 ChatGPT.exe，codex 的 MCP / 沙箱服务
/// （codex-auto-retry-mcp、codex-windows-sandbox-service）更是关不掉，
/// `agent_process_running("codex")` 永远回 true，于是悬浮窗那一行一直涨时、状态灯一直亮，
/// 点图标却回「Codex 没启动」——用户两次截图报的就是这个矛盾。
///
/// 窗口才是用户眼里的「开着」：`Scan::owns_window` 认的是该 exe 名下、非浮层的顶层窗口
/// （不可见/最小化到托盘也算，那是「在跑但没窗口」），进程退出时它自然为 false。
///
/// `None` = 这张表里没给它登记 exe 名单（gemini-cli / qwen-code 之类），无从判定，
/// 调用方必须当作「不知道」，不能据此判死。
pub fn agent_window_alive(agent_id: &str) -> Option<bool> {
    let (label, exes) = AGENT_EXES
        .iter()
        .find(|(id, _)| *id == agent_id)
        .filter(|(_, exes)| !exes.is_empty())?;
    Some(imp::any_window(label, exes, title_aliases(agent_id)))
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
    /// GetWindowLongW 的 index：扩展风格
    const GWL_EXSTYLE: i32 = -20;
    const SW_RESTORE: i32 = 9;
    const SW_SHOW: i32 = 5;

    // 扩展风格：这三样同时出现在「看得见但不该被当成主窗口」的浮层上
    // （ChatGPT 桌面版那个 566x983 的透明层就是 TOOLWINDOW | TRANSPARENT）
    const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

    /// 是不是「浮层 / 工具窗」这类不该被提上来的窗口。
    ///
    /// 只看这三样，**不看 WS_EX_LAYERED / WS_EX_NOREDIRECTIONBITMAP**：
    /// 透明窗口（本仓悬浮窗、Tauri 的 Codex++）自己就带这两个，排掉会把真窗口也排掉。
    fn is_overlay_style(exstyle: u32) -> bool {
        exstyle & (WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(cb: Option<unsafe extern "system" fn(Hwnd, isize) -> i32>, lparam: isize) -> i32;
        fn IsWindowVisible(hwnd: Hwnd) -> i32;
        fn IsIconic(hwnd: Hwnd) -> i32;
        fn GetWindowTextLengthW(hwnd: Hwnd) -> i32;
        fn GetWindowTextW(hwnd: Hwnd, buf: *mut u16, max: i32) -> i32;
        fn GetWindowLongW(hwnd: Hwnd, index: i32) -> i32;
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
        /// 可见、有标题、按 exe 命中的正常顶层窗口，Z 序（第一个 = 最上面那个）
        visible_exe: Vec<Hwnd>,
        /// 可见、有标题、按标题命中的（exe 名单漏配时的兜底）
        visible_title: Vec<Hwnd>,
        /// 可见、有标题、但风格是浮层 / 工具窗的（ChatGPT 那个透明层）：最后才考虑
        overlay_exe: Vec<Hwnd>,
        /// 不可见但确实属于该 exe 的顶层窗口（托盘 / 藏在后台）：亮出来再提
        hidden_exe: Vec<Hwnd>,
        /// 该 exe 的进程是否挂着**正常的**顶层窗口 —— 用来区分「没启动」与「在跑但没窗口」
        owns_window: bool,
    }

    impl Scan {
        /// 最该提上来那个窗口：先可见 + 按 exe，再按标题，再浮层，最后才是隐藏窗
        fn best(&self) -> Option<Hwnd> {
            self.visible_exe
                .first()
                .or_else(|| self.visible_title.first())
                .or_else(|| self.overlay_exe.first())
                .copied()
        }
    }

    /// EnumWindows 的上下文
    struct Ctx {
        exes: &'static [&'static str],
        /// agent 显示名（标题兜底用）
        label: &'static str,
        /// 标题兜底别名（见 `AGENT_TITLE_ALIASES`）
        aliases: &'static [&'static str],
        scan: Scan,
        /// pid → exe 名（同一个应用常有好几个顶层窗口，别重复开进程查）
        names: HashMap<u32, Option<String>>,
    }

    unsafe extern "system" fn enum_cb(hwnd: Hwnd, lparam: isize) -> i32 {
        let ctx = &mut *(lparam as *mut Ctx);
        let Ctx { exes, label, aliases, scan, names } = ctx;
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
        let overlay = is_overlay_style(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
        let name = names.entry(pid).or_insert_with(|| exe_name(pid));
        if let Some(name) = name.as_deref() {
            if exes.contains(&name) {
                // 挂着正常的顶层窗口就是「应用开着」——哪怕没标题、看不见。
                // 浮层不算：否则只剩一个透明浮层的应用会被报成「在运行但没找到窗口」
                if !overlay {
                    scan.owns_window = true;
                }
                if titled {
                    if !visible {
                        scan.hidden_exe.push(hwnd);
                    } else if overlay {
                        scan.overlay_exe.push(hwnd);
                    } else {
                        scan.visible_exe.push(hwnd);
                    }
                }
            }
        }
        // 标题兜底只在可见窗口上做：隐藏的工具窗标题里常带应用名（"…Tray"），
        // 拿它匹配等于把用户根本看不见的窗亮出来
        if visible && titled && !overlay && !label.is_empty() {
            let title = window_title(hwnd).to_lowercase();
            // label 是 display_name（"Codex"），Store 版窗口标题写的却是 "ChatGPT"
            if title.contains(&label.to_lowercase()) || aliases.iter().any(|a| title.contains(a)) {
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
    fn scan_windows(
        label: &'static str,
        exes: &'static [&'static str],
        aliases: &'static [&'static str],
    ) -> Scan {
        let mut ctx = Ctx {
            exes,
            label,
            aliases,
            scan: Scan {
                visible_exe: Vec::new(),
                visible_title: Vec::new(),
                overlay_exe: Vec::new(),
                hidden_exe: Vec::new(),
                owns_window: false,
            },
            names: HashMap::new(),
        };
        unsafe {
            EnumWindows(Some(enum_cb), &mut ctx as *mut Ctx as isize);
        }
        ctx.scan
    }

    /// 用户眼里「这个应用还开着」吗：有没有**看得见、有标题**的顶层窗口。
    ///
    /// 不用 [`Scan::owns_window`]：它只要有个非浮层的顶层窗口就算数，而 Electron /
    /// Store 应用（ChatGPT、Codex++）关掉界面之后还挂着一堆无标题的隐藏宿主窗，
    /// 那样判死永远不触发——正是用户报的「Codex 没启动，行还在跑」。
    ///
    /// 最小化不算「看不见」：最小化窗口的 IsWindowVisible 仍是 1，仍然计入。
    pub fn any_window(
        label: &'static str,
        exes: &'static [&'static str],
        aliases: &'static [&'static str],
    ) -> bool {
        let scan = scan_windows(label, exes, aliases);
        !scan.visible_exe.is_empty() || !scan.visible_title.is_empty()
    }

    pub fn activate(
        label: &'static str,
        exes: &'static [&'static str],
        aliases: &'static [&'static str],
    ) -> Result<(), String> {
        let scan = scan_windows(label, exes, aliases);
        // 留痕：用户点图标报「没启动」时要能对上**当时**到底扫到了什么——
        // exe 名单漏配、Store 版进程查不到 exe 名、窗口恰好被切到别的虚拟桌面，
        // 这三件事在日志里长得完全不一样，事后靠猜一个都对不上。
        tracing::info!(
            "激活 {label}：可见exe窗={} 标题命中={} 浮层={} 隐藏={} 挂着顶层窗={}",
            scan.visible_exe.len(),
            scan.visible_title.len(),
            scan.overlay_exe.len(),
            scan.hidden_exe.len(),
            scan.owns_window
        );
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
        Err(format!("{label} 没启动"))
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn activate(
        label: &'static str,
        _exes: &'static [&'static str],
        _aliases: &'static [&'static str],
    ) -> Result<(), String> {
        Err(format!("{label}：切窗口只在 Windows 上可用"))
    }

    /// 非 Windows 没有窗口扫描可做：一律「不知道」，调用方不会据此判死。
    pub fn any_window(
        _label: &'static str,
        _exes: &'static [&'static str],
        _aliases: &'static [&'static str],
    ) -> bool {
        true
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
