fn main() {
    // 护栏：release 构建必须启用 custom-protocol。
    //
    // 裸 `cargo build --release` 不会带上 Tauri CLI 自动加的 feature，此时
    // tauri 会按 dev 模式编译：前端资源不内嵌、get_app_url() 返回 devUrl
    // (http://localhost:5173)。打包出去后 5173 没有监听，所有 WebView 窗口都会
    // 显示 Chromium 的 ERR_CONNECTION_REFUSED 错误页——全屏置顶的流光窗尤其致命。
    // 宁可在编译期直接失败，也不要产出一个「看起来能跑」的坏 exe。
    //
    // 构建脚本里的 cfg!(debug_assertions) 指的是构建脚本自身，不能拿来判定目标
    // profile；用 Cargo 给构建脚本的 PROFILE 环境变量。
    let profile = std::env::var("PROFILE").unwrap_or_default();
    if profile == "release" && tauri_build::is_dev() {
        panic!(
            "release 构建缺少 custom-protocol feature（会用 devUrl 且不内嵌前端资源）。\
             请使用 `cargo build --release --features custom-protocol -p agent-bark-app`，\
             或直接用 `cargo tauri build`。"
        );
    }
    tauri_build::build()
}
