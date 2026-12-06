# Agent Bark · 悬浮窗定制版

<p align="center">
  <img src="doc/screenshots/widget.png" width="252" alt="悬浮窗">
</p>

<p align="center">
  <b>把「哪个 Agent 还在跑、跑了多久、谁刚干完」压在一张 240px 宽的小卡片里</b><br>
  <sub>v0.1.7-custom.1 · Windows 单文件 · 不装、不改系统</sub>
</p>

---

## 这是什么

[Agent Bark](https://github.com/DashingMonkey/agent-bark) 是一个盯 AI 编码 Agent 的桌面小工具：
它从各家 Agent 的 hook / 日志里收事件，把「谁在跑、跑到哪一步、谁跑完了」即时推到一块常驻的悬浮窗上。

**本仓库不是上游官方仓库**，是我在自己日常用法上改出来的一个 fork，基线是上游 **v0.1.7**（2026-10）。
上游后来发布的 0.1.8 ~ 0.1.11 重构了悬浮窗（改成固定 280px + 内部滚动 + 靠边隐藏），
而我要的是「卡片随内容伸缩、完成项单独分区、文字可以整片关掉」那一套，所以**没有跟上游合并**，
在这条基线上继续加功能。差异见下面的「相对上游做了什么」。

> 只在这个仓库发自己的构建：不改上游、不占用上游的更新通道。
> 应用内的「检查更新」仍指向上游 release 页，**不会**自动下载覆盖本版本。

## 相对上游做了什么

### 悬浮窗

- **五项显示开关彼此独立**：名字 / 状态文字 / 已用时长 / 状态灯 / 完成时刻。
  全关 = 只剩「Agent 图标 + 状态灯」两列，卡片窄到 81px。
- **已用时长**：进行中的行逐秒走；格式五档可选（`1:01` / `1′01` / `61秒` / `1分1秒` / `1m01s`）。
- **完成项单独分区**：完成的行不会立刻消失，而是落到卡片底部独立区，
  状态灯转绿、显示**完成时刻**（`13:44`）与**定格时长**（`9:46`），带分区台阶线、整行淡化与入场光效。
- **完成通知可关**：鼠标靠近时行尾浮现 `×` 手动关闭；也可以在设置里给一个定时自动关闭时长；
  未关闭又继续对话的会话会自动恢复成常驻行，时长从 0 重新计。
- **8 种背景预设 + 分项不透明度**：跟随主题 / 纯白 / 纯黑 / 石墨 / 极光 / 晚霞 / 森林 / 自定义色；
  背景、文字、图标、状态灯、次要文字各自独立滑动条，窗口本身是透明的（可把背景拉到最淡）。
- **单击 / 双击激活**：点行内 Agent 图标把它的窗口提到前台，两种点法自选；
  激活后是否顺手关掉这条完成通知也可选。
- **三击收行**：灰灯却没在跑的行最碍眼，连点三下把它从卡片上摘掉；它真有心跳就自己回来。
- **右键菜单**：固定位置 / 关闭悬浮窗；卡片收缩时窗口会临时撑宽，菜单不再被裁。

### 会话与判死

- **判死改看「窗口证据」而不是进程名**：Windows 上 `ChatGPT.exe` / `codex.exe` 常常十几个进程常驻，
  按进程名判断永远「还活着」。改成扫描该 Agent 的真实可见窗口（标题别名也认，例如 Codex 的窗口标题是 `ChatGPT`）。
- **静默标记**：超过 `quiet_after_sec` 没新活动 → 状态灯转灰 + 「静默 N 分」，行不消失；
  超过判死阈值才摘除（默认 3 分钟，`session.stale_after_sec` 可调）。
- **设置页状态灯图例**：五色含义（进行中 / 待确认 / 已完成 / 失败 / 静默）直接写在设置里。

### 通知与界面

- **光效可配**：边缘光效 / 全屏特效各自选类型，一轮时长 1–10 秒、重复 1–20 轮；
  两个通道都不亮时不创建覆盖窗（少一次无意义的闪）。
- 设置页修掉了「下拉长选项把整块设置顶出窗口」的布局问题，窄窗口下自动变单列。
- 悬浮窗自愈：显示器变化 / 分辨率改变后坐标夹回屏幕内，托盘图标重注册。

## 截图

| | |
|---|---|
| **悬浮窗**（4 条在跑 + 5 条已完成）<br><img src="doc/screenshots/widget.png" width="220"> | **关于页**（自定义版本号）<br><img src="doc/screenshots/about.png" width="380"> |
| **悬浮窗设置**<br><img src="doc/screenshots/settings-widget.png" width="380"> | **通知 / 光效设置**<br><img src="doc/screenshots/settings-notify.png" width="380"> |

<p align="center"><img src="doc/screenshots/settings-agents.png" width="620" alt="Agents 接入"></p>

## 快速开始

1. 到 [Releases](../../releases) 下载 `AgentBark.exe`。
2. 双击运行，**不需要安装**（单文件，便携）。首次运行会在托盘出现图标，并弹出主面板。
3. 主面板 → **Agents 接入** → 打开你用到的 Agent 开关（ZCode / Codex / Claude Code / Cursor / DeepSeekRuntime …），
   按页面提示把对应 hook 写进那个 Agent 的配置文件（页面里给了文件路径与一键写入）。
4. 主面板 → **悬浮窗** → 打开「启用悬浮窗」，然后按喜好调显示项、外观与完成分栏。
5. 悬浮窗按住可拖动；右键有「固定位置 / 关闭悬浮窗」。

> 端口默认 `36573`，配置里可以改。事件也可以通过
> `POST http://127.0.0.1:<port>/event` 从任意脚本推（header 需要 `x-bark-token`，见配置里的 token）。

## 数据目录

全部落在 `%APPDATA%\agent-bark\`：

| 文件 | 内容 |
|---|---|
| `config.json` | 配置（含悬浮窗位置、显示项、背景、完成项保留时长等） |
| `seen-ids.jsonl` | 已处理事件 id（去重） |
| `agent-bark.log` | 运行日志 |

删掉整个目录 = 恢复出厂设置（会重新分配端口与 token）。

## 悬浮窗配置速查

设置页能改的都在 `config.json` 的 `widget` 段里；设置页保存是即时的，手改文件则重启生效。

| 字段 | 默认 | 说明 |
|---|---|---|
| `enabled` | `true` | 总开关 |
| `x` / `y` | `-1` | 窗口位置（逻辑像素）；`-1` = 按默认右上角放置 |
| `pinned` | `false` | 固定位置（不响应拖动） |
| `show_name` | `true` | 显示名字 / 工作区标签 |
| `show_state` | `true` | 显示状态文字 |
| `show_elapsed` | `true` | 显示已用时长 |
| `show_finished_at` | `true` | 完成行显示完成时刻 |
| `show_dot` | `true` | 显示状态灯 |
| `elapsed_format` | `"cn"` | `mmss` / `prime` / `seconds` / `cn` / `compact` |
| `click_activate` | `true` | 点图标把 Agent 窗口提到前台 |
| `activate_on_double` | `false` | 需要双击才激活 |
| `dismiss_on_activate` | `true` | 激活完成行成功后顺手关掉该通知 |
| `triple_click_hide` | `true` | 三击把进行中的行从卡片摘掉 |
| `quiet_after_sec` | `120` | 多久没活动把灯转灰（0 = 不标记） |
| `completed_keep` | `5` | 完成项最多保留几条（0 = 完成即消失） |
| `completed_dismiss_sec` | `60` | 完成项驻留多久自动关闭（0 = 常驻到手动 ×） |
| `done_dot` | `true` | 完成行也显示状态灯（绿） |
| `done_dim` | `true` | 完成行整行淡化 |
| `done_band` | `false` | 完成区显示分区台阶线 |
| `completion_glow` | `true` | 新完成行入场光效 |
| `completion_glow_sec` | `2` | 光效一轮时长（1–10 秒） |
| `completion_glow_count` | `3` | 光效重复轮数（1–20） |
| `bg` | `"auto"` | `auto` / `white` / `black` / `gray` / `aurora` / `sunset` / `forest` / `custom` |
| `bg_opacity` | `0.92` | 背景不透明度（0.2–1.0；拉低即「透明悬浮窗」） |
| `text_opacity` / `icon_opacity` / `dot_opacity` | `1.0` | 文字 / 图标 / 状态灯各自的不透明度 |
| `faint_opacity` | `0.5` | 次要文字（时长 / 完成时刻）亮度 |
| `bg_custom` | `"#1d1d20"` | 自定义背景色（`bg = custom` 时生效） |
| `font_size` | `12` | 字号（9–14） |
| `font_color` | `""` | 字体色；空 = 跟随主题 |

判死阈值在 `session.stale_after_sec`（默认 180 秒），也可以设环境变量 `BARK_STALE_AFTER_MS` 覆盖。

## 从源码构建

需要 Windows + Rust（MSVC 工具链）+ Node 20+ + WebView2 Runtime（Win10/11 通常已自带）。

```powershell
pnpm install
# 前端产物（内嵌进 exe，必须带上 custom-protocol 才不会被当成 dev 预览）
cd app; node node_modules/vite/bin/vite.js build; cd ..
# 后端
cd app/src-tauri
cargo build --release --features custom-protocol
```

产物在 `app/src-tauri/target/release/AgentBark.exe`（单文件，约 19 MB）。

> 直接 `cargo build --release` 会在 workspace 根失败：`build.rs` 会检查 `custom-protocol` feature，
> 缺了就用 devUrl 且不内嵌前端资源。

## 已知限制

- **Windows 毛玻璃（acrylic / mica）在透明窗口上只会变成纯色**：`DwmSetWindowAttribute` 与
  `SetWindowCompositionAttribute` 对带 `WS_EX_LAYERED` 的透明窗口不合成背景模糊；
  远程桌面 / 某些虚拟机会话下 DWM 直接不做透明合成。所以这里的「透明」是**真·半透明**（背景色带 alpha），
  不是系统模糊。真模糊需要抓屏软件合成，代价是闪烁，已放弃（见 git 历史里的 revert）。
- 悬浮窗是 **无边框、不吃焦点** 的置顶小窗，不能放进任务栏，也不响应 Alt+Tab（这是刻意的）。
- 判死依赖窗口扫描：某些 Agent 关掉界面后仍挂着隐藏宿主窗，此时不会被判死，只能靠三击手动收。
- 只支持 Windows。

## 致谢 / 许可

上游 [DashingMonkey/agent-bark](https://github.com/DashingMonkey/agent-bark) 是原作者的作品，
本仓库只是在其 v0.1.7 源码上的个人修改，沿用上游许可（见 [LICENSE](LICENSE)）。
如果你只是想要一个稳定的成品，建议用上游官方版本；这里的改动都是按我自己的用法长出来的。
