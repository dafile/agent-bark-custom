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
use std::sync::atomic::{AtomicI64, Ordering};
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
    triple_click_hide: bool,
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
const BG_IDS: &[&str] = &[
    "auto",
    "white",
    "black",
    "gray",
    "aurora",
    "sunset",
    "forest",
    "custom",
];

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
        triple_click_hide: cfg.triple_click_hide,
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
            if let Err(e) = create(&app, &cfg, &state) {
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

/// 悬浮窗自愈：配置开着、窗口却不见了，就按记住的位置重建。
///
/// 窗口可能在我们完全没参与的情况下消失——RDP 断连重连、显示器热插拔、DWM /
/// 合成器重置、WebView2 宿主被系统回收。[`sync`] 只在启动和配置变化时跑，没有
/// 兜底时窗口就永久没了：2026-12-06 那次「悬浮窗不见了、右击托盘也没反应」
/// 就是这个状态，最后只能杀进程重启。巡检挂在 lib.rs 的 5 秒循环里。
///
/// 顺手把托盘图标重新注册一遍：能让悬浮窗消失的桌面级事件（Explorer 重建、
/// 会话重连）通常也会把托盘通知图标弄丢，两个症状同源。
///
/// 限流 30 秒：WebView2 真坏了的时候别每 5 秒重试一次、把日志刷满。
pub fn ensure_alive(app: &AppHandle, state: &Arc<AppState>) {
    if !read(&state.config).widget.enabled {
        return;
    }
    if app.get_webview_window(WIDGET_LABEL).is_some() {
        return;
    }
    const RETRY_MS: i64 = 30_000;
    static LAST_TRY: AtomicI64 = AtomicI64::new(0);
    let now = chrono::Utc::now().timestamp_millis();
    let last = LAST_TRY.load(Ordering::Relaxed);
    if last != 0 && now - last < RETRY_MS {
        return;
    }
    LAST_TRY.store(now, Ordering::Relaxed);
    tracing::warn!("悬浮窗窗口丢失，按记住的位置重建");
    sync(app, state);
    crate::tray_menu::force_reregister();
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

/// 位置夹回所在屏：屏分辨率变了、显示器被拔掉、用户把卡片拖到屏边缘外时，
/// 记录里可能留下屏外坐标（含负数）。夹回工作区，返回可直接落位的逻辑坐标。
///
/// 建窗与「前端上报位置」两条写路径共用同一口径，避免一边夹一边不夹。
pub fn clamp_position(app: &AppHandle, x: f64, y: f64) -> (f64, f64) {
    let (mx, my, mw, mh) = monitor_containing(app, x, y);
    (
        x.clamp(mx, (mx + mw - CARD_W).max(mx)),
        y.clamp(my, (my + mh - IDLE_H).max(my)),
    )
}

fn create(app: &AppHandle, cfg: &WidgetConfig, state: &Arc<AppState>) -> tauri::Result<()> {
    // 主线程操作标记：WebView2 建窗是最慢的一步（首次可能几秒），卡死时要点得出名字
    let _op = crate::watchdog::enter_op("widget::create");
    // 记住的位置；没放置过则用主屏右上角
    let (px, py) = if has_saved_position(cfg) { (cfg.x, cfg.y) } else { default_position(app) };
    // 位置夹回所在屏（屏分辨率变了不至于整卡落在屏外）
    let (x, y) = clamp_position(app, px, py);
    // 记录里的坐标是脏的（屏外 / 负数）就就地修好落盘：否则配置里一直留着
    // 超出工作区的值，每次启动都要夹一遍，用户看配置也莫名其妙（2026-12-06
    // 事故里 config 留着 x=-8）。只修「已放置过」的位置——哨兵 (-1,-1) 表示
    // 从未放置，默认位置每次现算，不该写成用户的选择。
    if has_saved_position(cfg) && ((x - cfg.x).abs() > 0.5 || (y - cfg.y).abs() > 0.5) {
        let state = state.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let _guard = crate::state::lock(&state.config_write);
            let mut fixed = crate::state::write(&state.config);
            fixed.widget.x = x;
            fixed.widget.y = y;
            if let Err(e) = fixed.save(&state.config_path) {
                tracing::warn!("修正悬浮窗坐标失败: {e:#}");
            } else {
                tracing::info!("悬浮窗坐标已夹回屏幕（x={x}, y={y}）");
            }
        });
    }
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
