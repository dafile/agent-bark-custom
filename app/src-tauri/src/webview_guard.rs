//! WebView 首帧/导航守卫：release 永不使用 devUrl，资源加载失败绝不铺成全屏错误页。
//!
//! wry 在 WebView2 上先调 `ICoreWebView2::Navigate(url)`（wry 0.55.1 webview2/mod.rs:531），
//! **之后**才注册 ContentLoading / NavigationCompleted / NavigationStarting 回调
//! （:647 / :659 / :674）。所以 `.on_navigation()` 拦不住首帧；失败导航
//! （ERR_CONNECTION_REFUSED）同样触发 NavigationCompleted → `PageLoadEvent::Finished`，
//! 只是 URL 是那个连不上的外部地址。
//!
//! 做法：所有动态创建的窗口初始 `.visible(false)`；全局 `.on_page_load` 在 Finished
//! 时校验 URL，可信才把「本该常驻显示」的窗口 show()，不可信记 error 并 destroy()。
//! main 窗与托盘菜单本来就由业务代码显式 show，守卫不碰它们的可见性。

use tauri::{webview::PageLoadEvent, Url, Webview, Wry};

/// 生产地址：Windows = `http://tauri.localhost/…`，其它平台 = `tauri://localhost/…`。
fn trusted_production_url(url: &Url) -> bool {
    url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost")
}

/// dev 构建放行 Vite 开发服务器；release 下永不放行任何外部地址。
fn trusted_dev_url(url: &Url) -> bool {
    cfg!(dev) && url.host_str() == Some("localhost") && url.port_or_known_default() == Some(5173)
}

/// 供 Builder 的 `.on_navigation()` 复用：拦运行时跳转/重定向。
pub fn url_allowed(url: &Url) -> bool {
    trusted_production_url(url) || trusted_dev_url(url)
}

fn needs_auto_show(label: &str) -> bool {
    label == crate::widget::WIDGET_LABEL || label.starts_with(crate::glow::GLOW_PREFIX)
}

/// 挂在 `tauri::Builder::on_page_load` 上的全局钩子（覆盖运行时动态建的窗）。
pub fn on_page_load(webview: &Webview<Wry>, payload: &tauri::webview::PageLoadPayload<'_>) {
    if payload.event() != PageLoadEvent::Finished {
        return;
    }
    let label = webview.label();
    let url = payload.url();
    if !url_allowed(url) {
        tracing::error!(
            label = %label,
            url = %url,
            "WebView 加载了非预期地址（release 误用 devUrl 或资源加载失败？），已销毁窗口"
        );
        let w = webview.clone();
        let _ = webview.run_on_main_thread(move || {
            let _ = w.window().destroy();
        });
        return;
    }
    if !needs_auto_show(label) {
        return; // main / tray-menu 由业务代码控制显隐
    }
    let w = webview.clone();
    let _ = webview.run_on_main_thread(move || {
        let _ = w.window().show();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_urls_are_trusted() {
        assert!(trusted_production_url(&Url::parse("http://tauri.localhost/glow.html").unwrap()));
        assert!(trusted_production_url(&Url::parse("https://tauri.localhost/index.html").unwrap()));
        assert!(trusted_production_url(&Url::parse("tauri://localhost/widget.html").unwrap()));
        assert!(!trusted_production_url(&Url::parse("http://localhost:5173/glow.html").unwrap()));
        assert!(!trusted_production_url(&Url::parse("http://example.com/").unwrap()));
        assert!(!trusted_production_url(&Url::parse("file:///C:/evil.html").unwrap()));
    }

    #[test]
    fn dev_url_is_allowed_only_in_dev_builds() {
        let dev = Url::parse("http://localhost:5173/glow.html").unwrap();
        if cfg!(dev) {
            assert!(url_allowed(&dev), "dev 构建应放行 Vite 开发服务器");
        } else {
            assert!(!url_allowed(&dev), "release 构建绝不能放行 devUrl");
        }
        assert!(!trusted_production_url(&dev));
    }

    #[test]
    fn auto_show_only_for_ambient_windows() {
        assert!(needs_auto_show("widget"));
        assert!(needs_auto_show("glow-0"));
        assert!(needs_auto_show("glow-burst-0"));
        assert!(!needs_auto_show("main"));
        assert!(!needs_auto_show("tray-menu"));
    }
}
