//! 桌面悬浮窗——当前活动会话的常驻小卡片（左图标 / 右状态，可拖动、可固定位置）。
//!
//! 与 glow 同一套窗口套路：透明、无边框、置顶、不进任务栏、**不可聚焦**
//! （绝不抢用户编辑器的焦点，但鼠标事件正常接收——这是与 glow 唯一的区别，
//! glow 是彻底点击穿透）。页面本体是 `app/widget.html` + `src/widget.ts`，
//! 拖动 / 右键菜单 / 位置上报都在前端完成；Rust 侧只负责：
//! - 按配置建窗 / 销毁（`sync`，配置开关翻转与启动时调用）；
//! - 按记住的位置落位，初始参数经 initialization_script 注入
//!   （窗口建好时 emit 的事件会丢，和 glow 同理）。
//!
//! 位置记忆的口径：`config.widget.{x,y}` 存卡片左上角（逻辑像素），
//! `pinned` 存「固定位置」（固定后前端不响应拖动，右键菜单里切换）。
//!
//! 显示项 / 完成分栏 / 外观（`WidgetStyle`）：Rust 不解释这些值，只做两件事——
//! 建窗时经 initialization_script 注入，配置热更新时把 `bark://widget-config`
//! 推给已存在的窗口（不重建，见 `sync`）。

use crate::state::{read, AppState};
use bark_core::WidgetConfig;
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

/// 悬浮窗窗口 label（capabilities/widget.json 按它授权）
pub const WIDGET_LABEL: &str = "widget";

/// 卡片宽度（逻辑像素，前端渲染同宽，两边必须一致）
pub const CARD_W: f64 = 240.0;
/// 空闲态（无进行中会话）高度（逻辑像素，首帧兜底；内容变化后由前端 set_size 跟随）
pub const IDLE_H: f64 = 38.0;

/// 建窗时注入的初始参数（见模块注释的「位置记忆口径」）
#[derive(Serialize)]
struct WidgetInit {
    x: f64,
    y: f64,
    width: f64,
    pinned: bool,
    /// 显示项 + 完成分栏 + 外观（见 WidgetStyle）
    style: WidgetStyle,
}

/// 悬浮窗的显示 / 外观参数：原样下发给前端，Rust 不解释它们。
///
/// 为什么不在 Rust 侧决定颜色：配色、渐变、行距全在 widget.html 的 CSS 里，
/// 后端再存一份就是两处真相；这里只负责把用户的选择带到窗口，并挡住明显非法的值
/// （canon_bg / clamp_opacity / canon_hex）。
#[derive(Serialize, Clone)]
struct WidgetStyle {
    show_name: bool,
    show_state: bool,
    show_elapsed: bool,
    show_finished_at: bool,
    show_dot: bool,
    elapsed_format: String,
    click_activate: bool,
    activate_on_double: bool,
    dismiss_on_activate: bool,
    quiet_after_sec: u64,
    completed_keep: u32,
    completed_dismiss_sec: u64,
    done_dot: bool,
    done_dim: bool,
    done_band: bool,
    completion_glow: bool,
    completion_glow_sec: u64,
    completion_glow_count: u32,
    bg: String,
    bg_opacity: f64,
    text_opacity: f64,
    icon_opacity: f64,
    dot_opacity: f64,
    faint_opacity: f64,
    bg_custom: String,
    font_size: f64,
    font_color: String,
}

/// 合法的背景预设 id（与前端 widget.ts 的 BG_PRESETS 一一对应，改一处要一起改）。
/// 未知值一律落回 auto（跟随主题）：手改 config.json 写错时卡片仍能正常显示。
///
/// `acrylic`（毛玻璃）不是 CSS 能做到的：它由系统 DWM 在**窗口背后**做实时模糊，
/// 模糊由 frost 模块自己合成（抓窗口背后的屏幕）。加进 BG_IDS 只是让它成为一个合法的配置值。
const BG_IDS: &[&str] = &[
    "auto",
    "acrylic",
    "white",
    "black",
    "gray",
    "aurora",
    "sunset",
    "forest",
    "custom",
];

// 注：毛玻璃预设 id "acrylic" 只在前端用（widget.ts 的 syncFrost 据此抓底图），
// 后端不再保留常量——模糊早就不在窗口材质里做了。

/// 背景 id 归一（未知 → auto）
pub fn canon_bg(raw: &str) -> &'static str {
    let v = raw.trim().to_ascii_lowercase();
    BG_IDS.iter().copied().find(|id| *id == v).unwrap_or("auto")
}

/// 不透明度归一：非有限值回落 0.92，其余夹到 0–1。
///
/// 允许 0（完全透明）：卡片底色与描边一起消失，只剩图标与状态灯——
/// 用户要的就是「看不见窗口本身」这一档。低不透明度下文字会读不清，这是使用者的选择。
pub fn clamp_opacity(raw: f64) -> f64 {
    if !raw.is_finite() {
        return 0.92;
    }
    raw.clamp(0.0, 1.0)
}

/// 单项不透明度归一（文字 / 图标 / 状态灯）：非有限值回落 1.0，其余夹到 0–1。
///
/// 与 clamp_opacity 只差兜底值：那是背景的 0.92，这三项默认「原样不淡化」。
pub fn clamp_alpha(raw: f64) -> f64 {
    if !raw.is_finite() {
        return 1.0;
    }
    raw.clamp(0.0, 1.0)
}

/// 自定义色归一：接受 #rrggbb 或 rrggbb（大小写无关），输出小写 #rrggbb；
/// 其它一律 None（调用方保留旧值，不把脏值写进配置）
pub fn canon_hex(raw: &str) -> Option<String> {
    let v = raw.trim().trim_start_matches('#');
    if v.len() == 6 && v.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(format!("#{}", v.to_ascii_lowercase()))
    } else {
        None
    }
}

/// 字号归一：夹到 9–14px（再小读不清，再大 240px 的卡片放不下名字 + 状态 + 时长），
/// 非有限值回落 12（旧版写死的字号）。
pub fn clamp_font_size(raw: f64) -> f64 {
    if !raw.is_finite() {
        return 12.0;
    }
    raw.clamp(9.0, 14.0)
}

/// 合法的用时格式 id（与前端 widget.ts 的 fmtElapsed 一一对应，改一处要一起改）。
///
/// mmss = 1:01 · prime = 1′01 · seconds = 61秒 · cn = 1分1秒 · compact = 1m01s
const ELAPSED_FORMATS: &[&str] = &["mmss", "prime", "seconds", "cn", "compact"];

/// 默认档（与 WidgetConfig::default 的 elapsed_format 保持一致）：
/// 中文界面里读起来最顺，也不容易跟「几点完成」的 HH:MM 混淆
const ELAPSED_FORMAT_DEFAULT: &str = "cn";

/// 用时格式归一：未知值回落默认档，免得手改 config.json 写出一个前端不认识的 id
pub fn canon_elapsed_format(raw: &str) -> &'static str {
    let v = raw.trim().to_ascii_lowercase();
    ELAPSED_FORMATS
        .iter()
        .copied()
        .find(|id| *id == v)
        .unwrap_or(ELAPSED_FORMAT_DEFAULT)
}

/// 字体颜色归一：只收 #rrggbb（设置页的颜色选择器只会给这个），
/// 其它一律回落空串 = 跟随主题。不把脏值写进配置，也不让它漏到 CSS 变量里。
pub fn canon_font_color(raw: &str) -> String {
    canon_hex(raw).unwrap_or_default()
}

/// 由配置生成下发用的样式（归一在这里统一做一次，前端拿到的永远是合法值）
fn style_of(cfg: &WidgetConfig) -> WidgetStyle {
    WidgetStyle {
        show_name: cfg.show_name,
        show_state: cfg.show_state,
        show_elapsed: cfg.show_elapsed,
        show_finished_at: cfg.show_finished_at,
        show_dot: cfg.show_dot,
        elapsed_format: canon_elapsed_format(&cfg.elapsed_format).to_string(),
        click_activate: cfg.click_activate,
        activate_on_double: cfg.activate_on_double,
        dismiss_on_activate: cfg.dismiss_on_activate,
        // 上限 1 小时与判死上限同口径：再大的值等于「永远不标记」，不如直接写 0 关闭
        quiet_after_sec: cfg.quiet_after_sec.min(3600),
        completed_keep: cfg.completed_keep.min(20),
        completed_dismiss_sec: cfg.completed_dismiss_sec.min(3600),
        done_dot: cfg.done_dot,
        done_dim: cfg.done_dim,
        done_band: cfg.done_band,
        completion_glow: cfg.completion_glow,
        completion_glow_sec: cfg.completion_glow_sec.clamp(1, 10),
        completion_glow_count: cfg.completion_glow_count.clamp(1, 20),
        bg: canon_bg(&cfg.bg).to_string(),
        bg_opacity: clamp_opacity(cfg.bg_opacity),
        text_opacity: clamp_alpha(cfg.text_opacity),
        icon_opacity: clamp_alpha(cfg.icon_opacity),
        dot_opacity: clamp_alpha(cfg.dot_opacity),
        faint_opacity: clamp_alpha(cfg.faint_opacity),
        bg_custom: canon_hex(&cfg.bg_custom).unwrap_or_else(|| "#1d1d20".to_string()),
        font_size: clamp_font_size(cfg.font_size),
        font_color: canon_font_color(&cfg.font_color),
    }
}

/// 对齐窗口与配置（配置开关翻转 / 保存配置后调用）：
/// 关闭 → 销毁；开启 → 不在就按记住的位置建窗，在就把配置变化推给它。
pub fn sync(app: &AppHandle, state: &Arc<AppState>) {
    let enabled = read(&state.config).widget.enabled;
    let app = app.clone();
    let state = state.clone();
    // 建窗/销毁必须主线程（WebviewWindowBuilder 非线程安全，同 glow）
    if let Err(e) = app.clone().run_on_main_thread(move || {
        let _op = crate::watchdog::enter_op("widget::sync");
        let exists = app.get_webview_window(WIDGET_LABEL).is_some();
        if !enabled {
            if exists {
                if let Some(w) = app.get_webview_window(WIDGET_LABEL) {
                    let _ = w.destroy();
                }
            }
            return;
        }
        if !exists {
            let cfg = read(&state.config).widget.clone();
            if let Err(e) = create(&app, &cfg) {
                tracing::warn!("悬浮窗创建失败: {e}");
            }
            return;
        }
        // 窗口已在：只推配置变化（显示项 / 完成分栏 / 外观），不重建窗口——
        // 重建会闪一下、还会丢右键菜单等前端瞬时状态
        let cfg = read(&state.config).widget.clone();
        let _ = app.emit_to(
            WIDGET_LABEL,
            "bark://widget-config",
            serde_json::json!({ "style": style_of(&cfg) }),
        );
    }) {
        tracing::warn!("悬浮窗同步失败（主线程不可用？）: {e}");
    }
}

/// 从未放置过（x/y = -1，文档哨兵）时的默认位置：主显示器右上角
fn default_position(app: &AppHandle) -> (f64, f64) {
    if let Ok(Some(mon)) = app.primary_monitor() {
        // scale_factor 防御（§2.18）：0/非有限值当 1.0，对齐 glow.rs 的 scale_or_one
        let s = crate::glow::scale_or_one(mon.scale_factor());
        let (mx, my) = (mon.position().x as f64, mon.position().y as f64);
        let (mw, _mh) = (mon.size().width as f64, mon.size().height as f64);
        return (mx / s + mw / s - CARD_W - 16.0, my / s + 60.0);
    }
    (60.0, 60.0)
}

/// 包含逻辑坐标点 (x,y) 的显示器的逻辑矩形 (x, y, w, h)。找不到回落主显示器。
///
/// Tauri 的 Monitor 全是物理像素，按各屏 scale_factor 折算成逻辑桌面空间后
/// 再做包含判定——配置里存的 x/y 是逻辑坐标，两边必须同口径。
/// scale_factor 统一经 [`crate::glow::scale_or_one`] 防御（§2.18）。
fn monitor_containing(app: &AppHandle, x: f64, y: f64) -> (f64, f64, f64, f64) {
    if let Ok(mons) = app.available_monitors() {
        for m in mons {
            let s = crate::glow::scale_or_one(m.scale_factor());
            let (lx, ly) = (m.position().x as f64 / s, m.position().y as f64 / s);
            let (lw, lh) = (m.size().width as f64 / s, m.size().height as f64 / s);
            if x >= lx && x < lx + lw && y >= ly && y < ly + lh {
                return (lx, ly, lw, lh);
            }
        }
    }
    match app.primary_monitor() {
        Ok(Some(m)) => {
            let s = crate::glow::scale_or_one(m.scale_factor());
            (
                m.position().x as f64 / s,
                m.position().y as f64 / s,
                m.size().width as f64 / s,
                m.size().height as f64 / s,
            )
        }
        _ => (0.0, 0.0, 1920.0, 1080.0),
    }
}

/// 「记住的位置」判定：哨兵是**精确的 -1.0**（文档明说，见 WidgetConfig::x）。
///
/// 旧实现写成 `x >= 0.0 && y >= 0.0`，把负坐标当「从未放置」——副屏在主屏
/// 左侧/上方时逻辑坐标就是负的（x=-1920 等），拖过去落盘后重启跳回主屏右上角（§1.5）。
/// 负坐标副屏是合法位置，只有 (-1, -1) 这一对哨兵才表示「从未放置」。
fn has_saved_position(cfg: &WidgetConfig) -> bool {
    cfg.x != -1.0 || cfg.y != -1.0
}

fn create(app: &AppHandle, cfg: &WidgetConfig) -> tauri::Result<()> {
    // 主线程操作标记：WebView2 建窗是最慢的一步（首次可能几秒），卡死时要点得出名字
    let _op = crate::watchdog::enter_op("widget::create");
    // 记住的位置；没放置过则用主屏右上角
    let (px, py) = if has_saved_position(cfg) { (cfg.x, cfg.y) } else { default_position(app) };
    let (mx, my, mw, mh) = monitor_containing(app, px, py);
    // 位置夹回所在屏（屏分辨率变了不至于整卡落在屏外）
    let x = px.clamp(mx, (mx + mw - CARD_W).max(mx));
    let y = py.clamp(my, (my + mh - IDLE_H).max(my));
    let init = serde_json::to_string(&WidgetInit {
        x,
        y,
        width: CARD_W,
        pinned: cfg.pinned,
        style: style_of(cfg),
    })
    .unwrap_or_else(|_| "null".to_string());

    WebviewWindowBuilder::new(app, WIDGET_LABEL, WebviewUrl::App("widget.html".into()))
        .title("agent-bark 悬浮窗")
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .closable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        // 首帧守卫：初始隐藏，URL 校验通过才显示（避免 devUrl 错误页）。
        .visible(false)
        .visible_on_all_workspaces(true)
        // 不可聚焦：悬停/点击都不把焦点从用户的编辑器里抢走（鼠标事件照常）
        .focusable(false)
        .disable_drag_drop_handler()
        .position(x, y)
        .inner_size(CARD_W, IDLE_H)
        .initialization_script(format!("window.__WIDGET_INIT__={init};"))
        .on_navigation(crate::webview_guard::url_allowed)
        .build()?;
    tracing::info!("悬浮窗已创建（x={x}, y={y}, pinned={}）", cfg.pinned);
    Ok(())
}

// ---------------------------------------------------------------------------
// 毛玻璃（软件合成：抓窗口背后的屏幕，再取面积平均）
// ---------------------------------------------------------------------------
//
// 苹果的 vibrancy = 系统合成器对**窗口背后**的内容做高斯模糊、叠一层材质色、提饱和。
// Windows 上的等价物本来是 DWM 的 DWMWA_SYSTEMBACKDROP_TYPE / SetWindowCompositionAttribute
// （都不占应用自己的渲染），但**远程桌面会话里 DWM 不合成亚克力**：实测给一个普通 WinForms
// 窗口调 ACCENT_ENABLE_ACRYLICBLURBEHIND，返回成功、画面仍是不透明纯色（本用户的机器就是
// RDP）。CSS 的 backdrop-filter 更不行——Chromium 在 Windows 上不跨窗口采样
// （tauri-apps/tauri#12986）。所以「把背景不透明度调低只剩深浅差别」不是参数问题，
// 而是根本没有那层模糊可以透出来。
//
// 这里自己做合成：
//   1. 窗口临时加 WS_EX_LAYERED + alpha=0，DwmFlush 一帧——抓到的就是它背后的屏幕；
//   2. 立刻恢复（约 20ms，且这一帧本来就是空的，人眼看不到闪）；
//   3. 按 cell×cell 取面积平均降采样，这本身就是一次 box blur，几十个格点就够；
//   4. base64 交给前端当卡片底图，浏览器再按 100% 拉回去（双线性插值 = 又一遍平滑）。
//
// 不引 png / image 依赖：降采样 + CSS 拉伸出来的效果肉眼无差（苹果的模糊半径也就
// 十几个像素），而每帧多压一张 PNG 只会让这个两秒一次的采样显得更重。

#[cfg(target_os = "windows")]
mod frost {
    use std::ffi::c_void;

    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_LAYERED: i32 = 0x0008_0000;
    const LWA_ALPHA: u32 = 0x0000_0002;
    const SRCCOPY: u32 = 0x00CC_0020;
    const BI_RGB: u32 = 0;
    const DIB_RGB_COLORS: u32 = 0;

    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_ppm: i32,
        y_ppm: i32,
        clr_used: u32,
        clr_important: u32,
    }

    #[repr(C)]
    struct BitmapInfo {
        header: BitmapInfoHeader,
        colors: [u32; 3],
    }

    #[link(name = "user32")]
    extern "system" {
        // HWND 用 isize：activate.rs 也声明了 GetWindowLongW，两边签名必须一致，
        // 否则 clashing_extern_declarations 会警告（同一符号两种原型）。
        fn GetDC(hwnd: isize) -> *mut c_void;
        fn ReleaseDC(hwnd: isize, hdc: *mut c_void) -> i32;
        fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        fn SetWindowLongW(hwnd: isize, index: i32, value: i32) -> i32;
        fn SetLayeredWindowAttributes(hwnd: isize, key: u32, alpha: u8, flags: u32) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
        fn CreateCompatibleBitmap(hdc: *mut c_void, w: i32, h: i32) -> *mut c_void;
        fn SelectObject(hdc: *mut c_void, obj: *mut c_void) -> *mut c_void;
        fn BitBlt(
            dst: *mut c_void,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            src: *mut c_void,
            sx: i32,
            sy: i32,
            rop: u32,
        ) -> i32;
        fn GetDIBits(
            hdc: *mut c_void,
            bmp: *mut c_void,
            start: u32,
            lines: u32,
            bits: *mut c_void,
            info: *mut BitmapInfo,
            usage: u32,
        ) -> i32;
        fn DeleteObject(obj: *mut c_void) -> i32;
        fn DeleteDC(hdc: *mut c_void) -> i32;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmFlush() -> i32;
    }

    /// 从屏幕 (x,y) 起抓 w×h 的像素（BGRA，行序自上而下）
    fn grab(x: i32, y: i32, w: i32, h: i32) -> Option<Vec<u8>> {
        unsafe {
            let screen = GetDC(0);
            if screen.is_null() {
                return None;
            }
            let mem = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp);
            let blit = BitBlt(mem, 0, 0, w, h, screen, x, y, SRCCOPY);
            let mut px = vec![0u8; (w as usize) * (h as usize) * 4];
            let mut info = BitmapInfo {
                header: BitmapInfoHeader {
                    size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    width: w,
                    // 负高度 = 自上而下，省掉再翻转一遍
                    height: -h,
                    planes: 1,
                    bit_count: 32,
                    compression: BI_RGB,
                    size_image: 0,
                    x_ppm: 0,
                    y_ppm: 0,
                    clr_used: 0,
                    clr_important: 0,
                },
                colors: [0; 3],
            };
            let got = GetDIBits(
                mem,
                bmp,
                0,
                h as u32,
                px.as_mut_ptr() as *mut c_void,
                &mut info,
                DIB_RGB_COLORS,
            );
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
            ReleaseDC(0, screen);
            if blit == 0 || got == 0 {
                None
            } else {
                Some(px)
            }
        }
    }

    /// 按 cell×cell 取面积平均（= 一次 box blur）
    fn downsample(px: &[u8], w: u32, h: u32, cell: u32) -> (u32, u32, Vec<u8>) {
        let ow = (w + cell - 1) / cell;
        let oh = (h + cell - 1) / cell;
        let mut out = Vec::with_capacity((ow * oh * 3) as usize);
        for oy in 0..oh {
            let y0 = oy * cell;
            let y1 = ((oy + 1) * cell).min(h);
            for ox in 0..ow {
                let x0 = ox * cell;
                let x1 = ((ox + 1) * cell).min(w);
                let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
                for sy in y0..y1 {
                    for sx in x0..x1 {
                        let i = ((sy * w + sx) * 4) as usize;
                        b += px[i] as u32;
                        g += px[i + 1] as u32;
                        r += px[i + 2] as u32;
                        n += 1;
                    }
                }
                let n = n.max(1);
                out.push((r / n) as u8);
                out.push((g / n) as u8);
                out.push((b / n) as u8);
            }
        }
        (ow, oh, out)
    }

    /// 标准 base64（前端 atob 直接解）
    pub fn b64(data: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::with_capacity(data.len() / 3 * 4 + 4);
        for chunk in data.chunks(3) {
            let b1 = *chunk.get(1).unwrap_or(&0) as u32;
            let b2 = *chunk.get(2).unwrap_or(&0) as u32;
            let n = ((chunk[0] as u32) << 16) | (b1 << 8) | b2;
            s.push(T[(n >> 18) as usize & 63] as char);
            s.push(T[(n >> 12) as usize & 63] as char);
            s.push(if chunk.len() > 1 {
                T[(n >> 6) as usize & 63] as char
            } else {
                '='
            });
            s.push(if chunk.len() > 2 {
                T[n as usize & 63] as char
            } else {
                '='
            });
        }
        s
    }

    /// 抓「hwnd 背后」的画面并降采样。抓之前必须把窗口自己藏掉（alpha=0），
    /// 否则抓到的全是卡片自己——拿截屏验证毛玻璃时最容易踩的就是这个坑。
    pub fn sample(hwnd: isize, cell: u32) -> Option<(u32, u32, Vec<u8>)> {
        unsafe {
            let mut rc = Rect::default();
            if GetWindowRect(hwnd, &mut rc) == 0 {
                return None;
            }
            let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
            if w <= 0 || h <= 0 {
                return None;
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
            SetWindowLongW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED);
            SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
            let _ = DwmFlush();
            let shot = grab(rc.left, rc.top, w, h);
            // 必须无条件恢复：中途失败会把悬浮窗永久留在「不可见」状态
            SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
            SetWindowLongW(hwnd, GWL_EXSTYLE, ex);
            let _ = DwmFlush();
            let px = shot?;
            Some(downsample(&px, w as u32, h as u32, cell.max(1)))
        }
    }
}

/// 抓一帧「窗口背后」的模糊底图，返回 (格点宽, 格点高, base64 RGB)
///
/// 由前端在 bg = acrylic 时按节拍调用（见 app/src/widget.ts 的 sampleFrost）；
/// 抓屏是同步阻塞的 GDI 调用，命令层必须放到 spawn_blocking 里跑。
pub fn frost_frame(window: &tauri::WebviewWindow, cell: u32) -> Option<(u32, u32, String)> {
    #[cfg(target_os = "windows")]
    {
        // HWND 内部是 *mut c_void，这里统一按 isize 传（与 activate.rs 的声明一致）
        let hwnd = window.hwnd().ok()?.0 as isize;
        let (w, h, rgb) = frost::sample(hwnd, cell.clamp(2, 32))?;
        Some((w, h, frost::b64(&rgb)))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, cell);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placed(x: f64, y: f64) -> bool {
        let mut cfg = WidgetConfig::default(); // 默认即哨兵 (-1, -1)
        cfg.x = x;
        cfg.y = y;
        has_saved_position(&cfg)
    }

    /// §1.5 回归：负坐标是副屏（主屏左侧/上方）的合法位置，不能被当「从未放置」——
    /// 否则拖到副屏落盘后重启跳回主屏右上角
    #[test]
    fn negative_coordinates_are_a_remembered_position() {
        assert!(!placed(-1.0, -1.0), "哨兵 (-1,-1) = 从未放置");
        assert!(placed(-1920.0, 60.0), "副屏在主屏左侧：x 为负是合法位置");
        assert!(placed(60.0, -1080.0), "副屏在主屏上方：y 为负是合法位置");
        assert!(placed(-1920.0, -1080.0));
        assert!(placed(0.0, 0.0));
        assert!(placed(100.0, 100.0));
        assert!(placed(-1.0, 2.0), "哨兵是 (-1,-1) 整对，单边 -1 不算「从未放置」");
    }
}
