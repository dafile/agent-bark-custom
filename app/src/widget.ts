// 桌面悬浮窗（对应 app/widget.html）。
//
// 独立入口，与主窗口的 Vue 应用无关。职责只有两件事：
// 1. 展示「当前活动」：进行中的会话（图标 + 四态状态）+ 最近一次
//    完成/失败事件的短暂驻留——状态口径与事件流、屏幕光效完全一致；
// 2. 窗口行为：按住拖动（右键菜单「固定位置」可锁住）、位置记忆
//    （经 save_widget_position 落盘，重启原位恢复）、右键菜单
//    （固定位置 / 关闭悬浮窗）、双击打开主面板（主窗口启动时不自动显示，
//    这里是它的入口之一）。
//
// 窗口几何：内容恒为固定宽的卡片，窗口尺寸跟随内容高度（行数变化时
// setSize）；右键菜单比窗口高，打开时把窗口临时撑到能容纳菜单、
// 关闭时还原。坐标口径：配置里的 x/y 是卡片左上角（逻辑像素），
// Rust 建窗与这里的位置上报共用这一口径（见 widget.rs 模块注释）。

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { currentMonitor, getCurrentWindow, LogicalPosition, LogicalSize } from "@tauri-apps/api/window";
import {
  api,
  EVENT_LABELS,
  agentIcon,
  agentName,
  agentShortName,
  isSubagentSession,
  PHASE_LABELS,
  placeholderName,
  SESSION_INDENT_MAX,
  sessionRows,
  type NormalizedEvent,
  type SessionRow,
  type SessionStatus,
  type WidgetCompletedItem,
} from "./api";
import { initTheme } from "./theme";
import { hideRowTip, scheduleRowTip } from "./widget-tip";
import logo from "./assets/logo.png";

const win = getCurrentWindow();

// 首帧已由 widget.html 的内联脚本定色；这里补上跨窗口同步——悬浮窗是常驻窗口，
// 主面板里一切主题它应当场换色，而不是等下次重建
initTheme();

/**
 * 显示项 / 完成分栏 / 外观（Rust 的 WidgetStyle 原样下发）。
 *
 * 与后端 `crates/bark-core/src/config.rs` 的 WidgetConfig 同名字段一一对应，
 * 默认值两边必须一致（首帧注入还没到、或旧版 Rust 不带 style 时的兜底）。
 */
interface WidgetStyle {
  show_name: boolean;
  show_state: boolean;
  show_elapsed: boolean;
  show_finished_at: boolean;
  show_dot: boolean;
  /** 已用时格式：mmss | prime | seconds | cn | compact（见 fmtElapsed） */
  elapsed_format: string;
  /** 点 agent 图标把这个 agent 的桌面窗口提到前台（只到窗口级，不跳会话） */
  click_activate: boolean;
  /** 需要连点两下才切窗口（默认单击）。见 activateIcon 的双击判定 */
  activate_on_double: boolean;
  /** 点完成行的图标切窗口成功后，顺手把这条通知关掉（省得再点 ×） */
  dismiss_on_activate: boolean;
  /** 静默阈值（秒）：超过这么久没新活动 → 灯转灰 + 标「静默 N 分」。0 = 不标记 */
  quiet_after_sec: number;
  completed_keep: number;
  completed_dismiss_sec: number;
  /** 已完成行是否画状态灯：关掉后「有灯 = 还在跑、没灯 = 已完成」 */
  done_dot: boolean;
  /** 已完成行整行淡化（悬停恢复） */
  done_dim: boolean;
  /** 已完成区加分区标记（左侧淡竖线 + 上下多留几像素） */
  done_band: boolean;
  /** 新完成项入场光效：只认后端专流推来的「真实终态首达」，不重播历史 */
  completion_glow: boolean;
  /** 一轮光效的秒数（1–10） */
  completion_glow_sec: number;
  /** 光效重复轮数（1–20）；总时长 = 秒数 × 轮数 */
  completion_glow_count: number;
  bg: string;
  bg_opacity: number;
  /** 文字 / 图标 / 状态灯的分项不透明度（0–1，默认 1 = 原样） */
  text_opacity: number;
  icon_opacity: number;
  dot_opacity: number;
  /** 次要文字（用时 / 完成时刻）亮度 0–1，1 = 与名字同色 */
  faint_opacity: number;
  bg_custom: string;
  /** 字号（9–14px）：名字按它渲染，其余文字按比例跟着缩 */
  font_size: number;
  /** 字体颜色 #rrggbb；空串 = 跟随主题 */
  font_color: string;
}

const DEFAULT_STYLE: WidgetStyle = {
  show_name: true,
  show_state: true,
  show_elapsed: true,
  show_finished_at: true,
  show_dot: true,
  elapsed_format: "cn",
  click_activate: true,
  activate_on_double: false,
  dismiss_on_activate: true,
  quiet_after_sec: 120,
  completed_keep: 5,
  completed_dismiss_sec: 60,
  done_dot: true,
  done_dim: true,
  done_band: false,
  completion_glow: true,
  completion_glow_sec: 2,
  completion_glow_count: 3,
  bg: "auto",
  bg_opacity: 0.92,
  text_opacity: 1,
  icon_opacity: 1,
  dot_opacity: 1,
  faint_opacity: 0.5,
  bg_custom: "#1d1d20",
  font_size: 12,
  font_color: "",
};

/** Rust 建窗时经 initialization_script 注入的初始参数 */
interface WidgetInit {
  x: number;
  y: number;
  width: number;
  pinned: boolean;
  style?: WidgetStyle;
}
const init: WidgetInit =
  (window as unknown as { __WIDGET_INIT__?: WidgetInit }).__WIDGET_INIT__ ??
  { x: 60, y: 60, width: 240, pinned: false, style: DEFAULT_STYLE };

/** 当前生效的显示 / 外观设置（设置页改动经 bark://widget-config 热更新到这里） */
let style: WidgetStyle = { ...DEFAULT_STYLE, ...(init.style ?? {}) };

const CARD_W = init.width;
/** 收缩后的最小窗口宽（只有图标 / 灯时别窄到看不见，也别窄到右键点不到） */
const COMPACT_MIN_W = 56;
const ROW_H = 26;
const PAD_V = 12;
/**
 * 子代理行「首级」的左内边距。
 *
 * 基准是主会话行里**正文起点**的偏移（行内边距 2 + 图标 15 + 行 gap 8 = 25，见 widget.html
 * 的 `.row-item` / `.agent-icon`），再加 6px 让子代理整体比父行的名字**略右一点**：
 * 完全齐平时（实测差 2px 内）只剩 ↳ 和小一号字体在表达层级，扫一眼分不出谁是父；
 * 略右移既不浪费宽度，又把「这是派生出来的」写在缩进上。
 *
 * 主会话行有图标、子代理行没有，按层级数直接缩进（2 起）会整体偏左一大截，所以首级
 * 直接顶到上面算出的位置，再深的层级才按级右移。
 */
const SUB_ALIGN_PX = 31;
const IDLE_H = 38;
/**
 * 已完成分栏与进行中列表之间的分隔线占高（与 widget.html 的 .sep 高度一致）。
 * 卡片高度按 行数 × ROW_H + 分隔线 累加，两边算的是同一个数。
 */
const SEP_H = 9;
/** 拖动停止多久后再读窗口位置落盘（等 OS 拖拽循环安静下来） */
const SAVE_DELAY_MS = 220;
/** 右键菜单与窗口边缘之间的留白（撑窗时两边各留这么多，见 openMenu） */
const MENU_PAD = 4;
/** 卡片上一次性的动作提示（点图标的回执）显示多久 */
const FLASH_MS = 1800;
/**
 * 判定「这一下是点图标还是拖窗口」的位移阈值（屏幕物理像素，横竖相加）。
 * 手抖一般 <3px；真拖动时 WebView2 根本收不到 mouseup（见 mousedown 那段注释），
 * 所以这里主要挡的是「按住没动够就松手的小幅拖拽」，宁可少触发也别误吞拖动。
 */
const CLICK_SLOP_PX = 5;
/** 同一次按下的 mouseup / click 双触发之间的最小间隔 */
const ACTIVATE_THROTTLE_MS = 400;
/** 按下到松手超过这么久就不算点击了（拖完再松手的情况） */
const CLICK_MAX_MS = 800;
/** 双击模式：两下之间超过这么久就当两次独立的单击（第一下什么都不做） */
const DOUBLE_CLICK_MS = 500;

type StateColor = "thinking" | "waiting" | "completed" | "failed";

let pinned = init.pinned;
let dragging = false;
/** 卡片高度（随行数变化），窗口尺寸跟随它 */
/**
 * 卡片**实际**宽度：名字列关掉时按内容收缩（见 render 里的量宽），窗口宽度跟着它走。
 * 固定 240 只适用于「有名字列」的情况——没有名字还留满宽，图标与状态之间会空出一大片。
 */
let cardW = CARD_W;
let expandedH = IDLE_H;

/**
 * 卡片上的一次性提示（点图标的回执：「Codex 没启动」之类），null = 不显示。
 * 用卡片内的一行而不是 #row-tip：那个跟「鼠标是否停在行上」耦合，手一移就没了；
 * 也不用主窗口的 toast——这是点图标的即时反馈，眼睛正看着卡片。
 */
let flash: string | null = null;
let flashTimer = 0;

/**
 * 按下时记下的 agent 图标（松手时判它算不算一次点击，见 document 的 mouseup）。
 * 不能像 × 那样在 mousedown 里直接 return：卡片只剩图标时，「按住图标拖窗」
 * 是最自然的拖法，一 return 就拖不动了。
 */
let iconPress: { el: HTMLElement; x: number; y: number; at: number } | null = null;
/**
 * 在图标上按下、但还没开始拖动时的起点（屏幕坐标）。
 *
 * 图标上按下**不能立刻** startDragging：那会进 OS 模态移动循环，把这次松手一起吞掉
 * （WebView2 收不到 mouseup），单击就永远触发不了激活。所以先记起点，
 * 指针真的移开 [`CLICK_SLOP_PX`] 再开拖（= 用户其实想拖窗口）。
 */
let pendingDrag: { x: number; y: number } | null = null;
/** 上一次切窗口的时刻：同一次按下的 mouseup / click 只算一次 */
let lastActivateAt = 0;
/** 双击模式下：第一下点的是哪个图标、什么时候（见 activateIcon） */
let lastIconClick: { agent: string; at: number } | null = null;

/**
 * 上一帧「是否存在多个工作区」的判定（由 [`currentRows`] 每次渲染更新）。
 *
 * 终态驻留行在 `onEvent` 里就要定名字，那时没有整份快照可遍历。它只决定终态行的行内
 * 标签带不带 ` · 工作区名` 后缀——不带的话，跨工作区时它跟另一个工作区的行长得一样，
 * 会被读成「挂在别人下面」（实测踩过）。
 */
let lastMixedWorkspaces = false;

interface Row {
  key: string;
  agent: string;
  /** 主标签：agent 名；跨工作区时带 ` · 工作区名` 后缀，占位父行是 `会话 …尾号`（见 [`rowLabel`]） */
  name: string;
  /**
   * 悬停提示文案（见 [`rowTip`]）；空串 = 该行不给提示（行上已经写着了）。
   * 用 `data-tip` 属性下发：行是每次 render 重建的，挂在元素上的监听会泄漏
   * （见 widget-tip.ts 的说明）。
   */
  tip: string;
  label: string;
  state: StateColor;
  /** 会话行（进行中的事件流）：只有这种行有「已用时」；驻留行（完成/中止）不算 */
  isSession: boolean;
  /**
   * 这一行最后一次心跳的时刻（unix ms）：静默标记按它算（见 syncQuiet）。
   * 只有真会话行有；占位父行 / 驻留行没有心跳，不参与
   */
  lastActivity?: number;
  /**
   * 这一行是**子代理**（派生出来的会话），不做「深度 0 = 根会话」的推断。
   *
   * 为什么必须显式带：`depth` 会被改（「手动终止」摘掉占位父行后，它下面的子代理顶格变成
   * `depth = 0`，见 [`currentRows`]），而图标 / ↳ / 弱化样式原先都拿 `depth` 判断，
   * 于是降级后的子代理行会被渲染成**带根行图标、无 ↳、不缩进**的样子（实测被用户抓到：
   * 「子代理标签 + 根行图标」同时出现）。判断「是不是子代理」用这个标记，判断「缩进多少」
   * 才用 `depth`。
   */
  subagent: boolean;
  /** 子代理行的缩进层级（0 = 主会话 / 驻留行 / 孤儿行）；>0 时行首渲染 ↳ 并按级缩进 */
  depth: number;
  /**
   * 父会话不在快照里：这行仍是子代理，但它上面会有一行**占位父行**兜着，
   * 所以照常缩进也不会被误读成「挂在上一行那个会话下」（见 api.ts 的 sessionRows）
   */
  parentMissing: boolean;
  /** 占位父行（合成的，快照里没有这个会话）：弱化渲染，不当真实会话看待 */
  placeholder: boolean;
  /**
   * 驻留行（终态）的父会话 id：用来把这行插到父行子树的正下方。
   *
   * 追加到列表末尾会让子代理的「任务完成」行落在**最后一行会话**的子树里，看着像挂在
   * 别的会话（尤其另一个工作区）下面（实测踩过）。
   */
  parentId?: string | null;
}

let sessions: SessionStatus[] = [];

/**
 * 已完成分栏里的一条（跨重启保留：落盘到 widget-completed.json）。
 *
 * 与旧的「单条 terminal 驻留帧」的区别：可以同时存在多条、有定格时长、能手动关闭，
 * 并且在同一个会话重新开跑时**回迁**成进行中的行（见 dropResumed）。
 */
interface CompletedRow {
  /** agent|session_id */
  key: string;
  agent: string;
  name: string;
  tip: string;
  /** 任务完成 / 任务失败 */
  label: string;
  state: "completed" | "failed";
  /** 这一回合用了多久（毫秒）；null = 算不出来，界面显示「—」 */
  durationMs: number | null;
  /** 完成时刻：定时关闭按它计时，重启后接着算而不是重新计满 */
  finishedAt: number;
}

let completed: CompletedRow[] = [];
/**
 * 完成行入场光效的**开始时刻**（unix ms）。
 *
 * 不存「待渲染一次」的标记：终态到达时后端会连发会话快照与专流，中间任何一次
 * render 都会重建整段 innerHTML。存开始时刻 + 每帧把已过去的秒数写成负的
 * animation-delay，DOM 重建后动画就从正确相位接着走，而不是每次快照都从头重播。
 * 重启读回的历史通知不标（见 loadCompleted），所以不会一启动就闪一片。
 */
const glowStart = new Map<string, number>();

/** 与 applyStyle 的 CSS 变量共用一套夹紧口径；旧版 Rust 不带字段时回落默认值 */
function clampStyleNum(v: unknown, lo: number, hi: number, fallback: number): number {
  const num = Number(v);
  return Number.isFinite(num) ? Math.min(hi, Math.max(lo, num)) : fallback;
}

/** 一轮光效秒数 × 轮数 = 总时长；render 与 markGlow 必须同口径 */
function glowTotalMs(): number {
  const sec = clampStyleNum(style.completion_glow_sec, 1, 10, 2);
  const count = Math.round(clampStyleNum(style.completion_glow_count, 1, 20, 3));
  return sec * count * 1000;
}

/** 光效到期后重画一次，把 .glow-new / opacity:1 摘掉（否则淡化完成行会一直停在 100%） */
let glowEndTimer = 0;
let glowEndAt = 0;

/**
 * 按**最早到期**的一条安排重画：短时间连来多条完成通知时，后一条不能把前一条
 * 的清理定时器推迟（否则开了「完成行淡化」时，先到那行会多亮一会儿）。
 * render() 清掉过期标记后也会调一次，保证定时器永远对齐当前最早的那条。
 */
function scheduleGlowEnd() {
  const total = glowTotalMs() + 60;
  const now = Date.now();
  let earliest = Infinity;
  for (const t of glowStart.values()) earliest = Math.min(earliest, t + total);
  if (!Number.isFinite(earliest)) {
    window.clearTimeout(glowEndTimer);
    glowEndTimer = 0;
    glowEndAt = 0;
    return;
  }
  if (glowEndTimer && glowEndAt <= earliest) return;
  window.clearTimeout(glowEndTimer);
  glowEndAt = earliest;
  glowEndTimer = window.setTimeout(() => {
    glowEndTimer = 0;
    glowEndAt = 0;
    render();
  }, Math.max(0, earliest - now));
}

/** 标记一条完成行开始入场光效（同 key 再完成一次 = 重新开始一轮） */
function markGlow(key: string) {
  if (!style.completion_glow) return;
  glowStart.set(key, Date.now());
  scheduleGlowEnd();
}

/**
 * 设置页「显示样例」插进来的那一条的固定 key。
 *
 * 固定而不是每次新 key：连点几下「插一条」只会替换、不会越堆越多。
 * 前缀 `preview:` 是它的身份标记——落盘 / 条数上限 / 自动关闭都按它豁免（见下）。
 */
const SAMPLE_KEY = "preview:sample";

/** 是不是设置页的样例行（不落盘、不自动关、不被条数挤掉） */
function isSampleKey(key: string): boolean {
  return key.startsWith("preview:");
}

/** 设置页「显示样例」推来的负载：字段都可缺，缺什么用什么兜底 */
interface CompletedPreview {
  agent?: string;
  name?: string;
  label?: string;
  state?: string;
  durationMs?: number | null;
}

/**
 * 会话本回合的开始时刻（key = agent|session_id）。
 *
 * 完成行的「用时长」要靠它算：终态事件到达时，快照里通常已经把这一行摘掉了
 * （daemon 收到终态立刻 remove），只能在还能看到快照时先把 started_at 记下来。
 */
const startedAtByKey = new Map<string, number>();

const appEl = document.getElementById("app") as HTMLElement;

// ---- 数据 ----

/// 会话快照代际：bark://sessions 推送递增它，拉取落地前核对——
/// 慢的旧拉取不得把推送来的新快照覆盖回旧数据
let sessionsSeq = 0;

async function loadSessions() {
  const seq = sessionsSeq;
  try {
    const s = await api.listActiveSessions();
    if (!Array.isArray(s)) {
      console.warn("会话快照负载异常，已忽略：", s);
      return;
    }
    if (seq === sessionsSeq) sessions = s; // 期间已有新推送接管：丢弃这份旧拉取
    render();
  } catch {
    /* 静默：推送通道可能仍在 */
  }
}

/**
 * 会话行的**主标签**：默认是 agent 名（图标同源，见 `agentIcon`）；跨工作区时加
 * ` · 工作区名` 后缀，且那时改用**简称**。
 *
 * 为什么跨工作区必须把工作区名写在行上：同一个 agent 在两个工作区各开一个会话时，两行
 * 都是「DeepSeek Harness」，光看行分不出谁是谁（实测踩过：用户把另一工作区的会话当成了
 * 「凭空多出来的会话」）。只有一个工作区时不写——纯冗余，还占宽度。
 *
 * 为什么那时改用简称：全称 + 后缀（`DeepSeek Harness · passport-vibemic`）在 240px 的
 * 卡片里必然被 ellipsis 从中间截掉，两个工作区截出来的可能都是 `DeepSeek Harness · p…`，
 * 等于白写。简称（`DSH · passport-vibemic`）才放得下能区分的那一段。
 */
function rowLabel(agent: string, project: string | null, mixedWorkspaces: boolean): string {
  return mixedWorkspaces && project ? `${agentShortName(agent)} · ${project}` : agentName(agent);
}

/**
 * 子代理行的主标签：`DSH 子代理` / `DeepSeek Harness 子代理`。
 *
 * **不写工作区名**：子代理跟它的父会话必然在同一个工作区，行上再写一遍既是冗余、又跟父行
 * 抢宽度（父行写工作区名是为了区分「同 agent 的多个工作区」，子代理没有这个歧义）。
 * 写「子代理」三个字反而解决了真正的问题——一眼看出这行是派生的，而不是又一个会话。
 *
 * 缩写在跨工作区时用（与父行的口径一致）：那时行上要放下「agent 名 + 子代理」。
 */
function subagentLabel(agent: string, mixedWorkspaces: boolean): string {
  return `${mixedWorkspaces ? agentShortName(agent) : agentName(agent)} 子代理`;
}

/**
 * 悬停提示的文案（指针停在该行上时浮出），`""` = 不给提示、不渲染 `data-tip`。
 *
 * 内容就是**工作区名本身**。为什么不带 agent 名：行上已经写着 agent（单一工作区）或
 * `DSH · 工作区`（跨工作区），提示里再拼一遍是重复；用户要的就是「这行是哪个工作区」。
 *
 * 工作区为什么放在悬停里而不是行内：**子代理与主会话在同一个工作区**，行内再写一遍纯属
 * 冗余（一张卡上同一个名字重复五六次）；它真正有用的场景是「同一个 agent 开了多个工作区」
 * ——鼠标一停就能确认这行是哪个会话，不用常驻占位。
 *
 * 子代理行不给提示（调用点直接跳过）：它的标签已经是 `X 子代理`，工作区与父行相同。
 */
function rowTip(project: string | null): string {
  return project ? project : "";
}

/**
 * 已「手动终止」的会话行：`agent|session_id` → 标记时刻。
 *
 * 用户按停止时**不合成新行**，而是把已经显示着的那一行就地标成「手动终止」（红点，
 * 与失败同色但文案不同）。为什么不用驻留行：那会多出一行「主的」，或者（父行已不在快照
 * 里时）合成一行 `会话 …尾号` —— 一串 id 尾号既难认、也不是用户想看的（实测被点名）。
 *
 * daemon 收到终态就把条目摘掉，所以这一行可能只存在一帧。为了让它**看得清**，标记会
 * 保留 [`ABORT_HOLD_MS`]：行从快照里消失后，用最后见过的样子把这一行补在列表末尾
 * （见 `currentRows`），到期自然退场。
 */
const abortedRows = new Map<string, number>();
/**
 * 手动终止行的保留时长。取 5s：够看清，又不会在卡片上赖着不走。
 */
const ABORT_HOLD_MS = 5000;
/**
 * 终止文案与主面板共用统一事件标签，各 agent 不单独决定展示名称。
 */
const ABORT_LABEL = EVENT_LABELS.run_aborted;
/**
 * 父会话被手动终止、但它的子代理还在跑时，**子代理行**的文案。
 *
 * 不沿用它们各自的事件相位（执行工具 / 思考中）：那是**父回合**的状态，父都被终止了还写
 * 「执行工具」会让人以为父还在干活。这四个字说的才是实情——子代理收尾之前，主会话这边
 * 不再有别的动静（用户的原话：主会话会等子会话自然结束后再被唤起）。
 */
const AWAIT_LABEL = "等待子代理";

/** 会话行/事件的统一身份键：与 api.ts 的 `visited` 同口径（`agent|session_id`） */
export function sessionRowKey(agent: string, sessionId: string): string {
  return `${agent}|${sessionId}`;
}

/**
 * 「手动终止」行的展示信息快照（按 [`sessionRowKey`] 存）。
 *
 * daemon 摘掉会话之后就再也算不出这一行的名字了（`subagentLabel` 需要「是否多工作区」、
 * `rowLabel` 需要工作区名），所以在它**还在快照里**的那几帧把名字/提示/缩进存下来，
 * 供保留期内重建这一行时使用。
 */
const abortedMemo = new Map<string, { name: string; tip: string; depth?: number; subagent: boolean }>();

/**
 * 「上一帧见到的样子」——**每一行**都记（键同 [`sessionRowKey`]），不只记手动终止的。
 *
 * 用途：父行从快照里消失、而它的子代理还在跑时，`sessionRows` 会合成一行占位父行
 * （`会话 …尾号`）当落脚点。一串 id 尾号既认不出是哪个 agent、也不好看（用户点名过两次），
 * 而这个会话本 agent 名我们**上一帧刚见过**——直接拿来用，标签降级成「已结束」。
 *
 * 与 [`abortedMemo`] 分家的原因：那个只在「手动终止」时写、且语义是「这一行被谁终止了」；
 * 这份是纯展示缓存，凡渲染过的行都进（父行正常结束 / 被判死摘档也走这条路）。
 */
const lastSeenRow = new Map<string, { name: string; tip: string }>();

/**
 * 完成/失败事件 → 底部完成分栏的一条驻留行。
 *
 * `allowTerminal` 只有后端专流 `bark://widget-completed` 才传 true：那条流要求
 * 「会话表真有一条在跑的条目被终态摘掉」（state.rs 的 SessionDelta::terminal_real），
 * 且排除 stale / 回声 / 子代理 / 空 session_id。全量 `bark://event` 是给事件流页的
 * 历史流，这里只保留 run_aborted 的就地打标；若也拿它造完成行，就会冒出
 * 「没跑过、用时几秒」的假完成项（用户实测）。
 */
function onEvent(ev: NormalizedEvent, allowTerminal = false) {
  // 推送负载兜底：null / 异常负载直接忽略，别把整个渲染循环冻在旧帧
  if (!ev || typeof ev !== "object") {
    console.warn("事件推送负载异常，已忽略：", ev);
    return;
  }
  const map: Partial<Record<NormalizedEvent["type"], [StateColor, string]>> = {
    run_completed: ["completed", EVENT_LABELS.run_completed],
    run_failed: ["failed", EVENT_LABELS.run_failed],
    run_aborted: ["failed", ABORT_LABEL],
  };
  const hit = map[ev.type];
  if (!hit) return;
  // 全量历史流只用来给「手动终止」就地打标；完成/失败只认专流（allowTerminal）
  const terminal = ev.type === "run_completed" || ev.type === "run_failed";
  if (terminal && !allowTerminal) return;
  if (ev.type === "run_aborted" && allowTerminal) return;
  if (ev.type === "run_aborted") {
    const key = sessionRowKey(ev.agent, ev.session_id);
    // 手动终止：**只把已经显示着的那一行就地标成「手动终止」**（见 abortedRows），
    // 绝不因此多出一行。合成行（`会话 …尾号`）是给「父行已不在快照里」的孤儿兜底用的，
    // 拿它表达「你自己按了停止」既难认（一串 id 尾号）又多出一行主的（实测被用户点名）。
    abortedRows.set(key, Date.now());
    // 顺手记下这一行「长什么样」——**用事件自己算，不依赖当时的快照**。
    // 为什么不依赖：abort 事件与快照推送是两条独立通道，事件到达时 `sessions` 可能已经
    // 不含这一行了（daemon 收到终态立刻摘条目），那时算不出名字 → 合成不出「手动终止」行
    // → 卡片上只剩孤儿子代理顶着的那行占位父行（`会话 …尾号`，实测被用户点名）。
    // 只补空档：已经在快照里就地标过的那种，用 `currentRows` 存下来的更准
    if (!abortedMemo.has(key)) {
      abortedMemo.set(key, {
        name: ev.is_subagent
          ? subagentLabel(ev.agent, lastMixedWorkspaces)
          : rowLabel(ev.agent, ev.project, lastMixedWorkspaces),
        tip: "",
        // 子代理恒挂在父行下面一级；主会话顶格。`undefined` = **不知道**（事件没带
        // `is_subagent`）：这样的一行**不缩进**，也就不带根行的图标（见 render 的图标条件），
        // 免得出现「子代理标签 + 根行图标」这种自相矛盾的一行
        depth: ev.is_subagent === true ? 1 : ev.is_subagent === false ? 0 : undefined,
        // 名字已经按「是不是子代理」选过了（子代理→`X 子代理`），这个标记只影响渲染方式
        subagent: ev.is_subagent === true,
      });
    }
    render();
    return;
  }
  abortedRows.delete(sessionRowKey(ev.agent, ev.session_id));
  abortedMemo.delete(sessionRowKey(ev.agent, ev.session_id));
  // 完成/失败不再是一条「闪过就走」的驻留帧，而是沉到卡片底部的已完成分栏：
  // 绿/红灯 + 定格用时、可手动关（×）、可定时关，并且重启后还在（见 persistCompleted）。
  const key = sessionRowKey(ev.agent, ev.session_id);
  const now = Date.now();
  const started = startedAtByKey.get(key);
  markGlow(key);
  pushCompleted({
    key,
    agent: ev.agent,
    // 完成行与它**取代的那一行同名**：跨工作区时会话行带 ` · 工作区名`、子代理行写
    // 「子代理」。名字不一致就会被读成「挂在别人下面」（实测踩过：子代理收尾那一瞬间，
    // 它的「任务完成」行看着挂到了另一个工作区的会话下）。
    name: ev.is_subagent
      ? subagentLabel(ev.agent, lastMixedWorkspaces)
      : rowLabel(ev.agent, ev.project, lastMixedWorkspaces),
    // 完成行是短命的一条，不给提示（免得高度/焦点刚变就浮一个框）
    tip: "",
    label: hit[1],
    state: hit[0] === "failed" ? "failed" : "completed",
    // 用时 = 终态时刻 − 该会话本回合的 started_at。算不出来（widget 刚启动、还没见过
    // 这个会话的快照）就记 null、界面显示「—」——宁可空着，也不拿 widget 启动时刻凑一个假数。
    durationMs: typeof started === "number" && started > 0 ? Math.max(0, now - started) : null,
    finishedAt: now,
  });
  render();
}

/**
 * 用时格式化。五种格式（设置页「用时格式」，id 与后端 widget.rs 的 ELAPSED_FORMATS 一致）：
 *
 * - mmss    1:01      分钟:秒；超过一小时 1:02:05
 * - prime   1′01      分′秒记号；超过一小时**不进位**，仍是总分钟 62′05
 * - seconds 61秒      纯秒数，最精确，长会话也最宽
 * - cn      1分1秒    中文；0 的分量省略（55秒 / 1分 / 1小时2分5秒）
 * - compact 1m01s     缩写；超过一小时 1h02m
 *
 * 逐秒刷新（tick）与完成行的定格时长走同一个函数，换格式后两边一致。
 * 未知格式按 mmss 处理：宁可显示成旧样子，也不要让空字符串把整列用时抹掉。
 */
function fmtElapsed(ms: number, fmt: string = style.elapsed_format): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const sec = total % 60;
  const two = (n: number) => String(n).padStart(2, "0");
  switch (fmt) {
    case "prime":
      // 总分钟 + ′秒：一小时以上不进位（62′05），宽度比 h:mm:ss 省
      return Math.floor(total / 60) + "′" + two(sec);
    case "seconds":
      return total + "秒";
    case "cn": {
      // 省略为 0 的分量：55秒 / 1分 / 1分1秒 / 1小时2分5秒。
      // 至少留一段，否则跑满整分钟那一刻会变成空字符串
      if (h > 0) return h + "小时" + (m > 0 ? m + "分" : "") + (sec > 0 ? sec + "秒" : m > 0 ? "" : "0秒");
      if (m > 0) return m + "分" + (sec > 0 ? sec + "秒" : "");
      return sec + "秒";
    }
    case "compact":
      if (h > 0) return h + "h" + two(m) + "m";
      if (m > 0) return m + "m" + two(sec) + "s";
      return sec + "s";
    case "mmss":
    default:
      return h > 0 ? h + ":" + two(m) + ":" + two(sec) : m + ":" + two(sec);
  }
}

/**
 * 完成时刻：HH:MM（24 小时）。
 *
 * 不写成「相对现在多久之前」：卡片刷新依赖的事件是稀疏的，相对时间会停在某个旧值上，
 * 看着像刚完成。墙上时间永远不会过期。
 */
function fmtClock(ts: number): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return "—";
  return d.getHours() + ":" + String(d.getMinutes()).padStart(2, "0");
}

/**
 * 只保留设置里允许的条数（完成项上新、旧的被挤出去）。
 *
 * 样例行（isSampleKey）不算进条数、也不会被挤掉：它是用户手动插进来盯着看的那一条，
 * 「保留条数」调到 0 时更不该连它也一起消失。
 */
function trimCompleted() {
  const keep = Math.max(0, Math.floor(style.completed_keep));
  let kept = 0;
  completed = completed.filter((c) => {
    if (isSampleKey(c.key)) return true;
    kept += 1;
    return kept <= keep;
  });
}

/**
 * 记一条完成项：同 key 的先摘掉再插到最前面（同一会话反复完成只留最新一条）。
 */
function pushCompleted(item: CompletedRow) {
  completed = [item, ...completed.filter((c) => c.key !== item.key)];
  trimCompleted();
  persistCompleted();
}

/**
 * 设置页「显示样例」：插一条完成通知，只为让人看清这一行长什么样。
 *
 * 与真实完成项的差别（都是为了「样例」这个身份）：不落盘、不参与自动关闭、
 * 不占「保留条数」的额度、key 固定（重复点只替换）。其余渲染路径完全一视同仁——
 * 样式就是真样式，否则预览没意义。
 */
function pushPreview(p: CompletedPreview | null | undefined) {
  if (!p || typeof p !== "object") {
    console.warn("样例负载异常，已忽略：", p);
    return;
  }
  const item: CompletedRow = {
    key: SAMPLE_KEY,
    agent: typeof p.agent === "string" && p.agent ? p.agent : "dsh",
    name: typeof p.name === "string" ? p.name : "",
    tip: "",
    label: typeof p.label === "string" && p.label ? p.label : EVENT_LABELS.run_completed,
    state: p.state === "failed" ? "failed" : "completed",
    durationMs: typeof p.durationMs === "number" ? p.durationMs : null,
    finishedAt: Date.now(),
  };
  completed = [item, ...completed.filter((c) => c.key !== SAMPLE_KEY)];
  markGlow(SAMPLE_KEY);
  render();
}

let completedSaveTimer = 0;
/** 落盘（防抖）：完成项要跨重启保留，事件密集时不至于每条都写一次文件 */
function persistCompleted() {
  window.clearTimeout(completedSaveTimer);
  completedSaveTimer = window.setTimeout(() => {
    // 样例行不落盘：它是「看一眼样式」的临时道具，重启后不该冒充一条历史通知
    const real = completed.filter((c) => !isSampleKey(c.key));
    void api.saveWidgetCompleted(real).catch((e) => console.warn("保存已完成列表失败：", e));
  }, 300);
}

/** 定时自动关闭：按各条自己的 finishedAt 算，重启后接着算而不是重新计满 */
function sweepCompleted() {
  const sec = style.completed_dismiss_sec;
  if (!sec || !completed.length) return;
  const now = Date.now();
  // 样例行不参与自动关闭：它的用途就是停在那儿让人看清楚样式
  const keep = completed.filter((c) => isSampleKey(c.key) || now - c.finishedAt < sec * 1000);
  if (keep.length === completed.length) return;
  completed = keep;
  persistCompleted();
  render();
}

/**
 * 会话重新开跑 → 摘掉它的完成项（用户决策：恢复会话重新从 0 计时）。
 *
 * 「进行中」的行由快照驱动、started_at 也是新回合的，所以这里只需要清完成项；
 * 重新开跑后这一行会重新出现在进行中列表里，用时从 0 起算。
 */
function dropResumed() {
  if (!completed.length) return;
  const alive = new Set(sessions.map((s) => sessionRowKey(s.agent, s.session_id)));
  const keep = completed.filter((c) => !alive.has(c.key));
  if (keep.length === completed.length) return;
  completed = keep;
  persistCompleted();
}

/** 启动时读回上次的完成项：重启后这些通知要还在，计时接着走 */
async function loadCompleted() {
  try {
    const items = await api.loadWidgetCompleted();
    if (!Array.isArray(items)) return;
    const now = Date.now();
    const sec = style.completed_dismiss_sec;
    const seen = new Set<string>();
    completed = items
      .filter((it) => it && typeof it.key === "string" && !!it.key && typeof it.finishedAt === "number")
      .filter((it) => (seen.has(it.key) ? false : (seen.add(it.key), true)))
      // 关掉进程那段时间里已经超时的条目不复活（否则一启动就闪一下又消失）
      .filter((it) => !(sec > 0 && now - it.finishedAt >= sec * 1000))
      .map((it) => ({
        key: it.key,
        agent: it.agent,
        name: it.name,
        tip: it.tip ?? "",
        label: it.label,
        state: it.state === "failed" ? ("failed" as const) : ("completed" as const),
        durationMs: typeof it.durationMs === "number" ? it.durationMs : null,
        finishedAt: it.finishedAt,
      }))
      .sort((a, b) => b.finishedAt - a.finishedAt);
    trimCompleted();
    // 重启读回的是历史通知：只恢复显示，不重新发光
    glowStart.clear();
    render();
  } catch (e) {
    console.warn("读取已完成列表失败：", e);
  }
}

/**
 * 量一次卡片实际宽度：名字列关掉时 .card 是 width:max-content（见 widget.html），
 * 内容有多宽卡片就多宽；名字在时仍是 --card-w，量到的就是 240。窗口宽度取这个值，
 * 「只看图标」才真的收缩成一条小条，而不是 240 宽里空出一大片。
 *
 * 除了 render()，tick()（用时变长）与 syncQuiet()（标上「静默 N 分」）也要调它——
 * 内容变宽后窗口不跟着变，多出来的那截会被窗口裁掉。
 */
function measureCardWidth() {
  const cardEl = appEl.querySelector(".card");
  const measured = cardEl ? Math.ceil(cardEl.getBoundingClientRect().width) : CARD_W;
  cardW = Math.max(COMPACT_MIN_W, Math.min(CARD_W, measured || CARD_W));
}

/** 每秒一次：刷新「用时」文字节点 + 处理定时自动关闭（不重建 DOM） */
function tick() {
  if (style.show_elapsed) {
    let changed = false;
    appEl.querySelectorAll<HTMLElement>(".elapsed[data-start]").forEach((el) => {
      const startAt = Number(el.dataset.start);
      if (!Number.isFinite(startAt) || startAt <= 0) return;
      const text = fmtElapsed(Date.now() - startAt);
      if (el.textContent !== text) {
        el.textContent = text;
        changed = true;
      }
    });
    /*
      名字列关掉时卡片是 width:max-content（内容多宽卡片多宽），窗口宽度在 render() 里量一次就定了。
      可用时每秒都在变长：「9秒」→「10秒」→「1分1秒」→「9分4秒」，字比卡片宽出来那一截会被窗口裁掉
      （实测：只显示用时 + 名字/状态都关掉时，长到 9 分多钟后末尾的「秒」被切掉）。
      所以文字一变就重量一次，宽度真的变了再同步窗口。
    */
    if (changed && document.documentElement.classList.contains("hide-name")) {
      const before = cardW;
      measureCardWidth();
      if (cardW !== before) void syncWindowSize().catch((e) => console.warn("同步悬浮窗尺寸失败：", e));
    }
  }
  syncQuiet();
  sweepCompleted();
}

/** 静默了多久的简写：不到一分钟写秒，否则写分（「静默标记」专用，不跟「用时格式」设置走） */
function fmtIdle(ms: number): string {
  const m = Math.floor(ms / 60000);
  return m >= 1 ? `${m}分` : `${Math.max(1, Math.floor(ms / 1000))}秒`;
}

/**
 * 静默标记：超过「静默提醒」阈值没新活动，就把状态灯转灰、状态文字后面标「静默 N 分」。
 *
 * 为什么不重建 DOM：一秒一次 innerHTML 会让卡片每秒闪一下，还会打断悬停提示。
 * 这里只改两处——.state 的 quiet class（CSS 负责把灯转灰）与 label 的文本。
 * 行本身不动：「静默」不等于「结束」，会话可能只是跑了个长工具；真的没了另有判死口径
 * （session.stale_after_sec，到点会连行一起消失）。
 *
 * @param remeasure 文本变了要不要重新量卡片宽度。render() 自己会量，传 false 免得白算一次
 */
function syncQuiet(remeasure = true) {
  const nodes = appEl.querySelectorAll<HTMLElement>(".state[data-idle-since]");
  if (!nodes.length) return;
  const raw = Number(style.quiet_after_sec);
  const sec = Number.isFinite(raw) && raw > 0 ? raw : 0;
  const now = Date.now();
  let changed = false;
  nodes.forEach((st) => {
    const since = Number(st.dataset.idleSince);
    if (!Number.isFinite(since) || since <= 0) return;
    const idle = now - since;
    const quiet = sec > 0 && idle >= sec * 1000;
    if (st.classList.contains("quiet") !== quiet) {
      st.classList.toggle("quiet", quiet);
      changed = true;
    }
    const label = st.querySelector<HTMLElement>(".label");
    if (!label) return;
    // data-base 是 render 写进去的原始文案（如「思考中」），静默期间临时在它后面加后缀
    const base = label.dataset.base ?? "";
    const text = quiet ? `${base} · 静默 ${fmtIdle(idle)}` : base;
    if (label.textContent !== text) {
      label.textContent = text;
      // 只有真显示出来才算变宽（状态文字被关掉时 label 是 display:none，宽度不受影响）
      if (!document.documentElement.classList.contains("hide-state")) changed = true;
    }
  });
  if (changed && remeasure) {
    // 名字关掉时卡片是 width:max-content，标上「静默 N 分」会比之前宽——重新量一次
    measureCardWidth();
    void syncWindowSize().catch((e) => console.warn("同步悬浮窗尺寸失败：", e));
  }
}

/**
 * 找出挂在某些行**下面**的所有行（按深度算，不看血缘 id）。
 *
 * 用深度而不是 `parentId`：树的顺序是 api 排好的（父行紧跟其子树），悬浮窗这里只是按
 * 深度推进栈。返回 `keys` 以便调用方在这些行被摘掉后把子树顶格。
 */
function rowsUnder(rows: Row[], roots: Set<string>): Set<string> {
  const prefixes: number[] = [];
  const under = new Set<string>();
  for (const r of rows) {
    while (prefixes.length && r.depth <= prefixes[prefixes.length - 1]) prefixes.pop();
    if (prefixes.length) under.add(r.key);
    if (roots.has(r.key)) prefixes.push(r.depth);
  }
  return under;
}

function currentRows(): Row[] {
  // 排序 + 挂树交给 api（与事件流的「运行中会话」区共用一份口径）：后端快照按
  // started_at 倒序平铺，直接用会让子代理与父行交错、看不出谁派生了谁。
  // 不截断：所有会话都展示（用户明确要求），卡片高度随行数增长
  const list = sessionRows(sessions);
  // 手动终止标记的过期：**还有活着的子代理引用这个父会话就不清**。
  //
  // 为什么不能按固定时长硬清：daemon 收到终态立刻摘掉父条目（`state.rs` 的 sessions.remove），
  // 而子代理还要跑很久。硬清之后父行只剩一行合成占位行 `会话 …尾号`——实测用户停止 51 秒后
  // 截图看到的正是它（事件本身到得了前端：DSH 的 `turn/end` 带 `reason.kind=aborted`，
  // 插件归一成 `run_aborted`，只是我把它 5 秒就丢了）。
  const now = Date.now();
  const stillHasChild = new Set<string>();
  for (const { session: s } of list) if (s.parent) stillHasChild.add(sessionRowKey(s.agent, s.parent));
  for (const [k, t] of abortedRows) {
    if (now - t > ABORT_HOLD_MS && !stillHasChild.has(k)) {
      abortedRows.delete(k);
      abortedMemo.delete(k);
    }
  }
  // 跨工作区判定（只数真实会话行）：≥2 个不同的工作区才把工作区名写进行内标签
  const projects = new Set<string>();
  for (const { session: s, placeholder } of list) {
    if (!placeholder && s.project) projects.add(s.project);
  }
  const mixedWorkspaces = projects.size > 1;
  // 驻留行在 `onEvent` 里就定好了名字，那时拿不到这里的判定（要遍历整份快照）——
  // 记在模块级供它取用。它只影响「跨工作区时行内要不要带工作区后缀」
  lastMixedWorkspaces = mixedWorkspaces;
  // 本轮快照里被标了「手动终止」的会话（键）——稍后用来把父行就地留下、并摘掉占位行
  // **直接从标记表填**，不要只在「这一行还在快照里」时填：daemon 摘条目的速度可能快过
  // 快照推送（事件与快照是两条独立通道），那时 `list` 里已经没有这一行，只在表格里补键
  // 就会漏掉整条常驻逻辑（实测踩过：父行消失、只剩合成占位行 `会话 …尾号`）
  // 本回合开始时刻：完成行要靠它算「用了多久」（终态事件到达时快照通常已经摘掉这一行），
  // 所以只要快照里还看得见就先记下来。占位父行不是真会话，不记。
  for (const { session: s, placeholder } of list) {
    if (!placeholder) startedAtByKey.set(sessionRowKey(s.agent, s.session_id), s.started_at);
  }
  const abortedKeys = new Set<string>(abortedRows.keys());
  const rows: Row[] = list.map(({ session: s, depth, parentMissing, placeholder }: SessionRow) => {
    const state: StateColor =
      s.phase === "waiting_permission" || s.phase === "waiting_input" ? "waiting" : "thinking";
    const sub = isSubagentSession(s);
    // 手动终止：把**已有的这一行**就地改成「手动终止」（见 abortedRows）。它是终态，
    // 所以不再走「等待中」的等待色
    const aborted = abortedRows.has(sessionRowKey(s.agent, s.session_id));
    // 这一行还在快照里：把「上一帧见到的样子」记准（常驻父行会用到）
    if (aborted && !placeholder) {
      abortedMemo.set(sessionRowKey(s.agent, s.session_id), {
        name: sub ? subagentLabel(s.agent, mixedWorkspaces) : rowLabel(s.agent, s.project, mixedWorkspaces),
        tip: sub ? "" : rowTip(s.project),
        depth,
        // 真实行子代理与否是确定的（快照里的 `parent`），记下来供合成行复用
        subagent: sub,
      });
    }
    // 占位父行没有 agent 级信息可取（它不是快照里的会话）：显示 `会话 …尾号`；
    // 子代理行写「子代理」而不是工作区名（它必然与父同工作区，见 subagentLabel）
    const name = placeholder
      ? placeholderName(s.session_id)
      : sub
        ? subagentLabel(s.agent, mixedWorkspaces)
        : rowLabel(s.agent, s.project, mixedWorkspaces);
    const tip = placeholder || sub ? "" : rowTip(s.project);
    // 每一行都留一份「上一帧见到的样子」：父行消失后要靠它把占位父行还原成真名字
    lastSeenRow.set(sessionRowKey(s.agent, s.session_id), { name, tip });
    return {
      key: s.session_id,
      agent: s.agent,
      name,
      // 子代理行不给提示：它的标签已经说清了「是什么」，工作区名与父行重复
      tip,
      // 未知 phase 兜底显示原值：undefined 漏进 escapeHtml 会抛 TypeError、悬浮窗冻结在旧帧
      label: placeholder ? "已结束" : aborted ? ABORT_LABEL : (PHASE_LABELS[s.phase] ?? String(s.phase)),
      state: aborted ? "failed" : state,
      isSession: !placeholder,
      lastActivity: s.last_activity,
      subagent: sub,
      depth,
      parentMissing,
      placeholder,
    };
  });
  // 占位父行一律还原成**真名字**：只要这一行还有子在跑，就没理由摆一串 id 尾号
  // （用户点名过两次）。名字取「上一帧见到的样子」；实在没见过（widget 是刚启动的）
  // 就退化成 agent 名 +「已结束」——那个 agent 名是确定的：合成占位行时用的是子代理的
  // agent，而子代理与父会话必然是同一个 agent。
  {
    const seen = new Set<string>();
    for (let i = 0; i < rows.length; i++) {
      const row = rows[i];
      if (!row.placeholder || seen.has(row.key)) continue;
      const key = sessionRowKey(row.agent, row.key);
      // 先算出这一行的子树（必须在本行被替换之前算——树序信息在这一步还在）
      const subtree = rowsUnder(rows, new Set([row.key]));
      if (!subtree.size) continue; // 没有子在跑：占位行失去意义，交给下面收掉
      seen.add(row.key);
      const memo = abortedMemo.get(key);
      const last = lastSeenRow.get(key);
      const aborted = abortedKeys.has(key);
      rows[i] = {
        key: row.key,
        agent: row.agent,
        name: memo?.name ?? last?.name ?? `${agentName(row.agent)} 已结束`,
        tip: memo?.tip ?? last?.tip ?? "",
        label: aborted ? ABORT_LABEL : "已结束",
        state: aborted ? "failed" : "completed",
        isSession: false,
        subagent: false,
        depth: 0,
        parentMissing: false,
        placeholder: false,
      };
      if (aborted) {
        for (const r of rows) {
          if (!subtree.has(r.key) || !r.subagent) continue;
          r.label = AWAIT_LABEL;
          r.state = "thinking";
        }
      }
    }
  }
  return rows;
}

// ---- 渲染 ----

function escapeHtml(s: unknown): string {
  // 入参一律先转字符串：agentName / phase 兜底值都可能漏进 undefined，
  // 直接 .replace 会抛 TypeError（悬浮窗会冻在旧帧）。
  // 不转单引号：本文件的拼接点全是**双引号属性或文本节点**（如 data-tip="…"）；
  // 哪天真往 `'…'` 属性里拼，这里要连 `'` → `&#39;` 一起加。
  return String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);
}

/** #rrggbb / #rgb / rrggbb → [r,g,b]；认不出来退回卡片默认深色 */
function hexToRgb(hex: string): [number, number, number] {
  const v = (hex || "").trim().replace("#", "");
  const full = v.length === 3 ? v.split("").map((c) => c + c).join("") : v;
  const n = /^[0-9a-fA-F]{6}$/.test(full) ? parseInt(full, 16) : NaN;
  return Number.isFinite(n) ? [(n >> 16) & 255, (n >> 8) & 255, n & 255] : [29, 29, 32];
}

/**
 * 背景预设 → { 卡片底色, 描边 }。
 *
 * 所有预设都乘上用户的不透明度：窗口本身是 transparent 的，alpha 就是「看得见的透明」，
 * 不需要（也没有）窗口级透明度。渐变预设同样按 alpha 叠，透出的是桌面而不是白底。
 */
// ---- 毛玻璃底图（软件合成） ----
//
// 后端的 frost_frame 会先把悬浮窗自己藏一帧（alpha=0 + DwmFlush），抓窗口背后的屏幕，
// 再按 6px 取面积平均，base64 回来。这里画进一张只有几十个像素宽的小 canvas 转成 dataURL，
// 当卡片底图用：浏览器再按 100% 拉回原尺寸时会有一次双线性插值，两层加起来就是「背后糊掉」。
//
// 为什么不靠 CSS backdrop-filter / DWM 亚克力：前者在 Windows 上不跨窗口采样
// （tauri-apps/tauri#12986），后者在远程桌面会话里 DWM 根本不合成——两者共同的结果就是
// 「背景不透明度越调越低、只剩深浅差别」，也就是用户说的「你做的真的对吗」。
let frostUrl = "";
let frostTimer: number | null = null;
let frostBusy = false;

async function sampleFrost(): Promise<void> {
  if (frostBusy || style.bg !== "acrylic") return;
  frostBusy = true;
  try {
    const frame = await invoke<{ w: number; h: number; data: string } | null>("frost_frame", {
      cell: 8,
    });
    if (!frame || !frame.w || !frame.h || typeof frame.data !== "string") return;
    const bin = atob(frame.data);
    const canvas = document.createElement("canvas");
    canvas.width = frame.w;
    canvas.height = frame.h;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    const img = ctx.createImageData(frame.w, frame.h);
    // 苹果的 vibrancy 不只是「糊」：HIG 说材质要 "blurs and adjusts the luminosity of
    // background content"，透过来的颜色还要被提饱和——不然拿到的是一层灰浆。
    // 这里按亮度把每个像素往两端推（灰度不变、彩度放大 1.45 倍）。
    const sat = 1.45;
    for (let i = 0, j = 0; i < img.data.length; i += 4, j += 3) {
      const r = bin.charCodeAt(j);
      const g = bin.charCodeAt(j + 1);
      const b = bin.charCodeAt(j + 2);
      const y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
      img.data[i] = Math.min(255, Math.max(0, y + (r - y) * sat));
      img.data[i + 1] = Math.min(255, Math.max(0, y + (g - y) * sat));
      img.data[i + 2] = Math.min(255, Math.max(0, y + (b - y) * sat));
      img.data[i + 3] = 255;
    }
    ctx.putImageData(img, 0, 0);
    const url = canvas.toDataURL("image/png");
    if (url !== frostUrl) {
      frostUrl = url;
      applyStyle();
    }
  } catch {
    // 抓屏失败（切了会话 / 屏幕锁了 / 被 UAC 挡住）：保留上一帧，别退回纯色
  } finally {
    frostBusy = false;
  }
}

/** 只有 bg=acrylic 才需要底图：其它预设是纯色/渐变，别白抓屏 */
function syncFrost() {
  if (style.bg === "acrylic") {
    if (frostTimer === null) {
      void sampleFrost();
      // 两秒一次：桌面本来就不怎么变，抓太勤只会让 GDI 抓屏抢渲染时隙
      frostTimer = window.setInterval(() => void sampleFrost(), 2000);
    }
  } else if (frostTimer !== null) {
    window.clearInterval(frostTimer);
    frostTimer = null;
    frostUrl = "";
  }
}

function bgCss(): { bg: string; border: string; light: boolean } {
  // 0 = 完全透明（只剩图标与状态灯，窗口看不见）；1 = 实心。上限见 clampOpacity 的 Rust 侧
  const a = Math.min(1, Math.max(0, Number.isFinite(style.bg_opacity) ? style.bg_opacity : 0.92));
  const themeLight = document.documentElement.dataset.theme === "light";
  const solid = (r: number, g: number, b: number, alpha = a) => `rgba(${r}, ${g}, ${b}, ${alpha})`;
  // 描边跟着不透明度一起衰减：a = 0 时底色与描边同时消失，窗口才真的看不见
  const edge = (r: number, g: number, b: number, base = 0.16) =>
    `rgba(${r}, ${g}, ${b}, ${Number((base * a).toFixed(3))})`;
  const grad = (c1: string, c2: string) => {
    const [r1, g1, b1] = hexToRgb(c1);
    const [r2, g2, b2] = hexToRgb(c2);
    return `linear-gradient(135deg, rgba(${r1}, ${g1}, ${b1}, ${a}) 0%, rgba(${r2}, ${g2}, ${b2}, ${a}) 100%)`;
  };
  switch (style.bg) {
    case "acrylic": {
      // 毛玻璃的模糊不在 CSS 里：后端每两秒抓一次「窗口背后」的屏幕画面（见 sampleFrost /
      // frost_frame），取面积平均后作为最底层的底图贴在这里。这里只叠玻璃表面那几层：
      // 斜向高光 + 材质色，浓度跟「背景不透明度」走。
      //
      // 三层顺序（CSS 多背景：先写的在上）：高光 → 材质色 → 背后画面。
      // film 上限 0.36：再浓就把底图盖没了，又变回上一版那种「半透明纯色」——
      // 那正是被用户看穿的地方（背后一点没糊，只有深浅差别）。
      // 材质色单独写成一层 linear-gradient 而不是 background-color：--card-bg 整串塞进
      // background 简写里，颜色只能出现在最后一项，而最后一项必须是底图。
      const top = 0.1 * a;
      const mid = 0.035 * a;
      const film = 0.36 * a;
      const [fr, fg, fb] = themeLight ? [250, 250, 252] : [22, 22, 26];
      const filmHex = Number(film.toFixed(3));
      const sheen = `linear-gradient(180deg, rgba(255, 255, 255, ${Number(top.toFixed(3))}) 0%, rgba(255, 255, 255, ${Number(mid.toFixed(3))}) 42%, rgba(255, 255, 255, 0) 100%)`;
      const filmLayer = `linear-gradient(rgba(${fr}, ${fg}, ${fb}, ${filmHex}), rgba(${fr}, ${fg}, ${fb}, ${filmHex}))`;
      const bg = frostUrl
        ? `${sheen}, ${filmLayer}, url("${frostUrl}") center / 100% 100% no-repeat`
        : `${sheen}, ${filmLayer}`;
      return {
        bg,
        border: themeLight
          ? `rgba(0, 0, 0, ${Number((0.1 * a + 0.06).toFixed(3))})`
          : `rgba(255, 255, 255, ${Number((0.16 * a + 0.05).toFixed(3))})`,
        light: themeLight,
      };
    }
    case "white":
      return { bg: solid(255, 255, 255), border: edge(0, 0, 0, 0.1), light: true };
    case "black":
      return { bg: solid(16, 16, 19), border: edge(255, 255, 255, 0.1), light: false };
    case "gray":
      return { bg: solid(52, 54, 61), border: edge(255, 255, 255, 0.14), light: false };
    case "aurora":
      return { bg: grad("#1e3a8a", "#0d9488"), border: edge(255, 255, 255), light: false };
    case "sunset":
      return { bg: grad("#7c2d12", "#831843"), border: edge(255, 255, 255), light: false };
    case "forest":
      return { bg: grad("#14532d", "#134e4a"), border: edge(255, 255, 255), light: false };
    case "custom": {
      const [r, g, b] = hexToRgb(style.bg_custom);
      // 自定义色按亮度挑描边：浅色底用深描边，否则边框会糊在背景里
      const bright = (r * 299 + g * 587 + b * 114) / 1000 > 150;
      return { bg: solid(r, g, b), border: bright ? edge(0, 0, 0, 0.12) : edge(255, 255, 255, 0.14), light: bright };
    }
    case "auto":
    default:
      // 自动 = 跟随主题：深色用近黑、浅色用白（旧版白卡片在浅色下就是这一档）
      return themeLight
        ? { bg: solid(255, 255, 255), border: edge(0, 0, 0, 0.08), light: true }
        : { bg: solid(29, 29, 32), border: edge(255, 255, 255, 0.1), light: false };
  }
}

/**
 * 把显示项 / 背景落到 DOM 上（根类名控制哪些文字隐藏，CSS 变量控制底色 / 描边 / 图标色）
 *
 * 图标色（--icon）跟**卡片底色**走，不跟主题走：zcode / cursor / kimi / grok 这些 svg 用
 * fill="currentColor"，底色改白而主题还是深色时，浅色图标会整片消失（实测用户把背景设成
 * 白色后，ZCode 的 Z 就变成白底白字）。浅色卡片配深图标、深色卡片配浅图标，两边都看得见。
 */
function applyStyle() {
  const root = document.documentElement;
  root.classList.toggle("hide-name", !style.show_name);
  root.classList.toggle("hide-state", !style.show_state);
  root.classList.toggle("hide-elapsed", !style.show_elapsed);
  root.classList.toggle("hide-finished", !style.show_finished_at);
  root.classList.toggle("hide-dot", !style.show_dot);
  // 已完成区的三条（与显示项独立）：灯 / 淡化 / 分区标记。
  // 注意 done_dot 与 show_dot 是两个开关：全局关灯后「没灯 = 已完成」这条判据就不成立了，
  // 所以两者互不覆盖——用户自己的组合，设置页有提示
  root.classList.toggle("hide-done-dot", !style.done_dot);
  root.classList.toggle("dim-done", style.done_dim);
  root.classList.toggle("band-done", style.done_band);
  // 点图标切窗口的开关只影响「图标能不能点」的观感（手型 + 悬停提亮），
  // 真正的拦截在 activateIcon 里——开关关掉时点了什么也不会发生
  root.classList.toggle("click-icon", style.click_activate);
  // 字号走 CSS 变量：widget.html 里名字用 var(--fs)，状态 / 用时按它相对缩放。
  // 后端已夹过 9–14，这里再夹一遍兜住「旧版 Rust 不带这个字段」的默认值
  const fs = Number(style.font_size);
  root.style.setProperty("--fs", `${Number.isFinite(fs) ? Math.min(14, Math.max(9, fs)) : 12}px`);
  // 字体颜色：空串（或不是 #rrggbb）= 跟随主题，删掉行内变量让 :root / 浅色主题的默认值接管
  const fg = typeof style.font_color === "string" ? style.font_color : "";
  if (/^#[0-9a-fA-F]{6}$/.test(fg)) root.style.setProperty("--fg", fg);
  else root.style.removeProperty("--fg");
  // 毛玻璃要单独的圆角与内高光：材质铺满窗口矩形，圆角必须与 DWM 的系统圆角对齐
  root.classList.toggle("bg-acrylic", style.bg === "acrylic");
  // 毛玻璃要底图：切进来就开抓，切走就停（其它预设不该有抓屏开销）
  syncFrost();
  const { bg, border, light } = bgCss();
  root.style.setProperty("--card-bg", bg);
  root.style.setProperty("--card-border", border);
  // currentColor 的图标（zcode / cursor / kimi / grok …）按底色取反，见本函数上方的说明。
  // 写行内变量：widget.html 的 :root 值只是首帧（applyStyle 之前）的兜底
  root.style.setProperty("--icon", light ? "#232327" : "#e8e8ea");
  // 分隔线 / 分区竖线同理：白卡片上的 rgba(255,255,255,a) 等于没有（实测分区标记零像素变化），
  // 线色也按底色深浅取——深色卡片用浅线，浅色卡片用深线
  root.style.setProperty("--line", light ? "rgba(0, 0, 0, 0.10)" : "rgba(255, 255, 255, 0.10)");
  root.style.setProperty("--line-strong", light ? "rgba(0, 0, 0, 0.16)" : "rgba(255, 255, 255, 0.18)");
  // 分项不透明度：文字 / 图标 / 状态灯各走一个 CSS 变量，只淡自己那一层。
  // 背景是「底色 alpha」（--card-bg 里的 a），与这三项互不影响；
  // 兜底 1 = 不淡化，旧版 Rust 不带这些字段时外观完全不变
  const alpha = (v: unknown): string => {
    const n = Number(v);
    return String(Number.isFinite(n) ? Math.min(1, Math.max(0, n)) : 1);
  };
  root.style.setProperty("--text-o", alpha(style.text_opacity));
  root.style.setProperty("--icon-o", alpha(style.icon_opacity));
  root.style.setProperty("--dot-o", alpha(style.dot_opacity));
  // 次要文字（用时 / 完成时刻）亮度：0.5 = 旧版写死的 50% 淡出，1 = 与名字同色。
  // 单独兜底 0.5（不能用上面 alpha() 的 1）——旧版 Rust 不带这个字段时外观不该变白
  const faint = Number(style.faint_opacity);
  root.style.setProperty("--faint-o", String(Number.isFinite(faint) ? Math.min(1, Math.max(0, faint)) : 0.5));
  // 完成行入场光效：一轮时长 / 重复轮数都走 CSS 变量，widget.html 的 @keyframes 读它们。
  // 后端已夹过范围，这里再兜住旧版 Rust 不带字段的情况
  const glowSec = clampStyleNum(style.completion_glow_sec, 1, 10, 2);
  const glowCount = Math.round(clampStyleNum(style.completion_glow_count, 1, 20, 3));
  root.style.setProperty("--glow-duration", `${glowSec}s`);
  root.style.setProperty("--glow-count", String(glowCount));
}

function render() {
  // 清掉已经过期的光效标记，并记下总时长（每帧都按真实起点算已过秒数）
  const glowNow = Date.now();
  const glowTotal = glowTotalMs();
  for (const [k, t] of glowStart) if (glowNow - t >= glowTotal) glowStart.delete(k);
  scheduleGlowEnd();
  const glowActive = style.completion_glow;
  // 行要整段重建（innerHTML）：提示框记的是旧行的元素，重建后它的位置就没人维护了。
  // 重建即收起——下次 mouseover 会按新行重新排（见 widget-tip.ts 的时序说明）
  hideRowTip();
  const list = currentRows();
  // 名字列关掉时，占位父行（父会话不在快照里时补的那行）只剩下一个孤零零的灯：
  // 它本来就没有图标，名字再一关就只是个空行，留着等于凭空多一行空白，直接不画
  const shown = style.show_name ? list : list.filter((r) => !r.placeholder);
  // 主题 / 背景可能在两次渲染之间变了（跟随系统切换、设置页热更新），每帧重新落一遍 CSS 变量
  applyStyle();
  // 已完成分栏：按设置截断。completed_keep = 0 就等于旧行为（完成即消失）
  const done = style.completed_keep > 0 ? completed.slice(0, Math.floor(style.completed_keep)) : [];
  if (!shown.length && !done.length && !flash) {
    appEl.innerHTML = `<div class="card"><div class="row-item idle"><img src="${logo}" alt="" /><span>空闲 · 没有进行中的会话</span></div></div>`;
  } else {
    appEl.innerHTML =
      `<div class="card">` +
      shown
        .map((r) => {
          // 子代理行：行首 ↳（层级缩进内联给出——深度是数据，不是样式），
          // 名字与状态由 CSS 弱化（见 widget.html 的 .row-item.sub）。
          // 父会话不在快照里的子代理**不顶格**：api 会给它补一行占位父行（见 sessionRows），
          // 它照常缩进挂在占位行下面——顶格平铺会被读成「挂到了别的会话下面」（实测事故）
          // 缩进：首级顶到正文起点（与上一行的会话名对齐，见 SUB_ALIGN_PX），再深的层级
          // 按级右移；层级封顶（与事件流同一口径，见 SESSION_INDENT_MAX）——卡片只有
          // 240px，一直右移会把名字挤没。
          // 注意：缩进看 `depth`，而「是不是子代理」看 `r.subagent`——子代理可能因为
          // 父行被摘掉而 `depth = 0`（见 currentRows），那时它仍是子代理行
          const step = Math.min(r.depth, SESSION_INDENT_MAX) - 1;
          // 占位父行没有 ↳ 记号，补回记号占的宽度，才与别的行的正文起点一致
          const pad = r.subagent ? SUB_ALIGN_PX + Math.max(step, 0) * 11 : r.placeholder ? SUB_ALIGN_PX - 3 : 0;
          const indent = pad > 0 ? ` style="padding-left:${pad}px"` : "";
          const mark = r.subagent ? `<span class="tree">↳</span>` : "";
          // 占位父行与子代理行都不放图标：子代理的父行就在正上方，同一棵树必然同 agent；
          // 占位行则根本不知道是哪个 agent 的会话（它不在快照里）
          // data-agent 给「点图标切窗口」用（见 document 的 mouseup）：图标上带着是哪个 agent，
          // 点它才知道要提谁的窗口
          const icon =
            r.subagent || r.placeholder
              ? ""
              : `<span class="agent-icon" data-agent="${escapeHtml(r.agent)}">${agentIcon(r.agent)}</span>`;
          // 工作区名走悬停提示（data-tip，由 widget-tip.ts 的委托监听消费）：
          // 空串 = 该行没什么可补充的，不提示
          // 悬停提示也是一段文字：名字列关掉（= 只想看图标）时不再挂提示，
          // 否则鼠标一停就浮出工作区名，等于「隐藏文字」没做到
          const tip = style.show_name && r.tip ? ` data-tip="${escapeHtml(r.tip)}"` : "";
          const cls = `${r.subagent ? " sub" : ""}${r.placeholder ? " placeholder" : ""}`;
          // 已用时：从本回合 started_at 起算，每秒由 tick() 只改这个文字节点（不重建 DOM）。
          // 拿不到开始时刻（占位行 / widget 刚启动还没见过这个会话）显示「—」，不编数字
          const startAt = r.isSession ? startedAtByKey.get(sessionRowKey(r.agent, r.key)) : undefined;
          // 只有真会话行有心跳时刻：占位父行 / 驻留行都没有，静默标记对它们没意义
          const idleAttr =
            r.isSession && typeof r.lastActivity === "number" && r.lastActivity > 0
              ? ` data-idle-since="${r.lastActivity}"`
              : "";
          const elapsed =
            typeof startAt === "number" && startAt > 0
              ? `<span class="elapsed" data-start="${startAt}">${fmtElapsed(Date.now() - startAt)}</span>`
              : `<span class="elapsed">—</span>`;
          return (
            `<div class="row-item${cls}"${indent}${tip}>` +
            mark +
            icon +
            `<span class="name">${escapeHtml(r.name)}</span>` +
            // data-idle-since：最后一次心跳（静默标记按它算，见 syncQuiet）；
            // label 的 data-base 存原始文案——静默时临时改写成「… · 静默 N 分」，恢复时要还原
            `<span class="state ${r.state}"${idleAttr}><i class="dot"></i><span class="label" data-base="${escapeHtml(r.label)}">${escapeHtml(r.label)}</span></span>` +
            elapsed +
            `</div>`
          );
        })
        .join("") +
      // 已完成分栏：分隔线（.sep）+ 每条一行。灯是完成色（绿）/ 失败色（红），
      // 用时**定格**在完成那一刻（durationMs，不再随 tick 走），× 手动关闭
      (done.length
        ? `<div class="sep"></div>` +
          done
            .map((c) => {
              // 入场光效：只标还在总时长内、且开关开着的那条；重启读回的历史项不标。
              // 负的 animation-delay = 已经过去的秒数 → innerHTML 重建后动画接着走，不重播。
              const glowAt = glowStart.get(c.key);
              const glow = glowActive && typeof glowAt === "number" && glowNow - glowAt < glowTotal;
              const glowElapsed = glow ? Math.min(glowTotal, Math.max(0, glowNow - glowAt!)) / 1000 : 0;
              const glowStyle = glow ? ` style="--glow-delay:-${glowElapsed.toFixed(2)}s"` : "";
              const tip = style.show_name && c.tip ? ` data-tip="${escapeHtml(c.tip)}"` : "";
              const elapsed = `<span class="elapsed static">${c.durationMs != null ? fmtElapsed(c.durationMs) : "—"}</span>`;
              // 完成行也要挂 agent 图标：「谁完成了」和进行中的行是同一个问题，
              // 只留一个绿点就得靠猜（名字列关掉时更没处猜）
              // data-done-key：点这个图标切窗口成功后，可以顺手把这条通知关掉（见 activateIcon）
              const icon = `<span class="agent-icon" data-agent="${escapeHtml(c.agent)}" data-done-key="${escapeHtml(c.key)}">${agentIcon(c.agent)}</span>`;
              // 完成时刻（HH:MM）紧跟图标（用户要求：几点完成靠左贴图标，用了多久靠右贴状态灯）。
              // 它和「显示已用时」互不影响：两个开关各管自己的元素，同时开就同时显示。
              const finished = style.show_finished_at
                ? `<span class="finished">${fmtClock(c.finishedAt)}</span>`
                : "";
              return (
                `<div class="row-item done${c.state === "failed" ? " failed" : ""}${glow ? " glow-new" : ""}"${glowStyle}${tip}>` +
                icon +
                finished +
                `<span class="name">${escapeHtml(c.name)}</span>` +
                `<span class="state ${c.state}"><i class="dot"></i><span class="label">${escapeHtml(c.label)}</span></span>` +
                elapsed +
                `<button type="button" class="row-x" data-done-key="${escapeHtml(c.key)}" title="关闭这条通知" aria-label="关闭这条通知">×</button>` +
                `</div>`
              );
            })
            .join("")
        : "") +
      // 一次性提示（点图标的回执）排在最后一行，FLASH_MS 后自动收起
      (flash ? `<div class="row-item flash"><span class="flash-text">⚠ ${escapeHtml(flash)}</span></div>` : "") +
      `</div>`;
  }
  // 静默标记要在量宽之前跑：它会把「思考中」改写成「思考中 · 静默 3 分」，卡片宽度跟着变
  syncQuiet(false);

  // 量一次卡片实际宽度（见 measureCardWidth 的注释）
  measureCardWidth();

  // 全部行都展示（不折叠）：卡片高度 = 行数 × 行高（+ 有完成分栏时的一条分隔线），行多了卡片就长
  const bodyRows = shown.length + done.length + (flash ? 1 : 0);
  expandedH = bodyRows ? PAD_V + bodyRows * ROW_H + (done.length ? SEP_H : 0) : IDLE_H;

  void syncWindowSize().catch((e) => console.warn("同步悬浮窗尺寸失败：", e));
}

// ---- 窗口尺寸 ----

async function syncWindowSize() {
  if (menuOpen) return; // 菜单把窗口撑大过，尺寸由 closeMenu 还原，别在这儿缩回去
  await win.setSize(new LogicalSize(cardW, expandedH));
}

// ---- 拖动与位置记忆 ----

/** 落盘去抖定时器：onMoved 高频触发，停稳后才读位置写配置 */
let saveTimer = 0;

async function saveCurrentPosition() {
  // 菜单会把窗口临时撑高/上移（见 openMenu），期间的位置不是用户放置的，不落盘
  if (menuOpen || menuMoving) return;
  try {
    const [pos, scale] = await Promise.all([win.outerPosition(), win.scaleFactor()]);
    await api.saveWidgetPosition(Math.round(pos.x / scale), Math.round(pos.y / scale));
  } catch (e) {
    console.warn("保存悬浮窗位置失败：", e);
  }
}

function schedulePositionSave() {
  window.clearTimeout(saveTimer);
  saveTimer = window.setTimeout(() => void saveCurrentPosition().catch((e) => console.warn("保存悬浮窗位置失败：", e)), SAVE_DELAY_MS);
}

// 位置落盘的主路径是 onMoved，拖动收尾走 startDragging() 的 promise 完成（见下面
// mousedown 处理器里的 .finally）：Windows 上 startDragging 进 OS 模态移动循环后，
// WebView2 收不到松手时的 mouseup（只有小幅点按才收得到）——旧实现只靠 mouseup
// 复位 dragging，会「拖完了却没存」（下次打开回到移动前的位置），且 dragging 永久
// 卡 true（菜单不再自动收起、onMoved 的落盘守卫失效）。现在 dragging=false /
// 补落盘 / 重评可见性统一在 startDragging 落定的 .finally 里收尾，document mouseup
// 保留当兜底。onMoved 在拖动过程中持续触发，停稳后的最后一次就是最终位置。
// 菜单挪窗（menuMoving）期间的移动不算拖动，天然被 dragging 挡住。
void win.onMoved(() => {
  if (!dragging) return;
  schedulePositionSave();
}).catch((e) => console.warn("订阅悬浮窗移动事件失败：", e));

// 按住即拖（startDragging 必须在 mousedown 处理器里调用）；固定位置后不再响应拖动。
// 双击打开主面板也在 mousedown 里判（e.detail >= 2）：第一下的 startDragging
// 会进 OS 拖拽循环、吞掉第二次 mouseup，`dblclick` 事件根本不会来——
// Tauri 自带的标题栏拖动脚本（window/scripts/drag.js）就是靠 detail 区分单击/双击的。
appEl.addEventListener("mousedown", (e) => {
  // 行尾的 × 是按钮：按它不启动拖动（否则单击变拖窗、click 也就收不到了）
  if ((e.target as Element | null)?.closest?.(".row-x")) return;
  if (menuOpen) {
    void closeMenu().catch((err) => console.warn("收起悬浮窗菜单失败：", err)); // 点在菜单外（卡片上）：只收菜单，不开始拖
    return;
  }
  if (e.button !== 0) return;
  // 按下点是不是 agent 图标：先记下来，松手时（document 的 mouseup）再判「这算不算一次点击」
  const iconEl = (e.target as Element | null)?.closest?.(".agent-icon[data-agent]") as HTMLElement | null;
  // 开关开着时，图标上的第二下算「激活」（双击模式要的就是这一下），不算「打开主面板」
  const onIcon = !!iconEl && style.click_activate;
  if (e.detail >= 2 && !onIcon) {
    void api.showPanel().catch((err) => console.warn("打开主面板失败：", err)); // 双击：打开主面板（与托盘菜单「显示主窗口」同一条命令路径）
    return;
  }
  iconPress = iconEl ? { el: iconEl, x: e.screenX, y: e.screenY, at: Date.now() } : null;
  if (pinned) return;
  if (onIcon) {
    // 图标上按下先别开拖（否则拖拽循环会吞掉 mouseup，单击永远触发不了激活——
    // 「点图标没反应、双击才有反应」就是这么来的）。等指针真移开再拖，见下面的 mousemove
    pendingDrag = { x: e.screenX, y: e.screenY };
    return;
  }
  dragging = true;
  // startDragging 的 promise 要到 OS 拖拽循环结束才落定，天然就是「拖完了」信号
  // （mouseup 会被拖拽循环吞掉，不能当收尾）：finally 里统一复位 dragging、
  // 补一次落盘（onMoved 已在拖动中持续排，这里兜住「停稳后没有新事件」的场景）。
  // document mouseup 保留当兜底。
  win
    .startDragging()
    .catch((e) => console.warn("启动拖动失败：", e))
    .finally(() => {
      dragging = false;
      schedulePositionSave();
    });
});
// 图标上按下之后：指针真的离开起点（> CLICK_SLOP_PX）才开始拖动。
// 用捕获阶段监听 window：卡片内部的元素 stopPropagation 也挡不住捕获阶段。
window.addEventListener(
  "mousemove",
  (e) => {
    const start = pendingDrag;
    if (!start) return;
    if (Math.abs(e.screenX - start.x) + Math.abs(e.screenY - start.y) <= CLICK_SLOP_PX) return;
    pendingDrag = null;
    iconPress = null; // 已经在拖了：这次按下不再算点击
    dragging = true;
    win
      .startDragging()
      .catch((err) => console.warn("启动拖动失败：", err))
      .finally(() => {
        dragging = false;
        schedulePositionSave();
      });
  },
  true,
);

document.addEventListener("mouseup", (e) => {
  // 松手了，不管这次算不算点击，延迟拖动都不该再挂着
  pendingDrag = null;
  // 点图标切窗口：真假点击在这里分辨。真拖动时 WebView2 收不到这次 mouseup（见上），
  // 收得到的都是「按一下就走」——再用位移与时长挡掉手抖、小幅拖拽残留
  const press = iconPress;
  iconPress = null;
  if (press && Date.now() - press.at <= CLICK_MAX_MS) {
    const drift = Math.abs(e.screenX - press.x) + Math.abs(e.screenY - press.y);
    if (drift <= CLICK_SLOP_PX) void activateIcon(press.el);
  }
  if (!dragging) return;
  dragging = false;
  // 兜底路径（主路径是 startDragging 的 .finally，见上面 mousedown 处理器）：
  // 等 OS 拖拽循环安静下来再读最终位置（松手瞬间 outerPosition 可能还没落定）
  schedulePositionSave();
});

/**
 * 点 agent 图标：把这个 agent 的桌面窗口提到前台。
 *
 * 只到窗口级——会话级深链三家里只有 Codex 支持（codex://threads/<id>），ZCode 只能开到
 * 工程、dsh 只能聚焦窗口（见 activate.rs 的模块注释），做一半反而更难解释，所以统一提窗口。
 *
 * 失败（没启动 / 在运行但没窗口 / 系统不给切前台）就把后端的中文原因浮在卡片上：
 * 悬浮窗是 focusable(false) 的，没有 toast 也没有焦点可抢，提示只能写在卡片里。
 */
async function activateIcon(icon: HTMLElement) {
  if (!style.click_activate) return;
  const agent = icon.dataset.agent;
  if (!agent) return;
  const now = Date.now();
  // 双击模式：第一下只记住（并作废上一次的），第二下落回同一个图标才算数。
  // 中间换了图标或超时，都从那一下重新开始数
  if (style.activate_on_double) {
    const first = lastIconClick;
    if (!first || first.agent !== agent || now - first.at > DOUBLE_CLICK_MS) {
      lastIconClick = { agent, at: now };
      return;
    }
    lastIconClick = null;
  }
  // 固定位置时没有拖拽循环吞事件，同一次按下可能先后送来 mouseup 与 click
  if (now - lastActivateAt < ACTIVATE_THROTTLE_MS) return;
  lastActivateAt = now;
  try {
    await api.activateAgentWindow(agent);
  } catch (e) {
    // 没切开就不动这条通知：用户还看得见它，才知道是哪个应用没启动
    showFlash(String(e));
    return;
  }
  // 完成行的图标（render 里写了 data-done-key）：切窗口成功 = 这条通知已经「用过」了，
  // 顺手关掉，省得再去点 ×。进行中的行没有这个属性，行为不变。
  // 失败走上面的 catch，绝不关——否则「点了没反应，通知还消失了」更迷惑
  const doneKey = icon.dataset.doneKey;
  if (doneKey && style.dismiss_on_activate) {
    completed = completed.filter((c) => c.key !== doneKey);
    persistCompleted();
    render();
  }
}

/** 卡片上的一次性提示（见 widget.html 的 .flash）：占一行，FLASH_MS 后自己收起 */
function showFlash(text: string) {
  window.clearTimeout(flashTimer);
  flash = text;
  render();
  flashTimer = window.setTimeout(() => {
    flash = null;
    render();
  }, FLASH_MS);
}

// 双击悬浮窗的动作并入上面的 mousedown（e.detail >= 2）——见那里的原因说明。

// ---- 行悬停提示（工作区名）----
//
// 事件委托而不是逐行挂监听：行是每次 render 重建 innerHTML 的，挂在元素上的监听会随帧泄漏
// （见 widget-tip.ts）。`mouseover` / `mouseout` 会冒泡，正好用来在容器上接。
appEl.addEventListener("mouseover", (e) => {
  const row = (e.target as Element | null)?.closest?.(".row-item[data-tip]") as HTMLElement | null;
  // 移到同卡片里**没有**提示的行（多工作区时行内已写工作区名、占位行、驻留行）也要收起：
  // 不处理的话上一条提示会 stale 地挂在桌上——`mouseout` 那边只在真正离开卡片时才收，
  // 行与行之间移动的 `relatedTarget` 非空，收不到这里
  if (!row) {
    if ((e.target as Element | null)?.closest?.(".row-item")) hideRowTip();
    return;
  }
  scheduleRowTip(row.dataset.tip ?? "", row);
});
appEl.addEventListener("mouseout", (e) => {
  // 只在真正离开卡片时收起：行与行之间移动会连发 out/in，靠 in 那边接管即可
  if (!(e as MouseEvent).relatedTarget) hideRowTip();
});
appEl.addEventListener("mouseleave", hideRowTip);
// 拖动 / 右键菜单 / 双击打开面板时提示都该消失（不然会挂在桌面上）
appEl.addEventListener("mousedown", hideRowTip);

// ---- 完成项的 × （手动关闭）----
//
// 事件委托：行是每次 render 重建 innerHTML 的，逐行挂监听会随帧泄漏（同 widget-tip.ts）。
// 关闭 = 从列表里摘掉并落盘，重启后不会又冒出来。
appEl.addEventListener("click", (e) => {
  const btn = (e.target as Element | null)?.closest?.(".row-x") as HTMLElement | null;
  if (!btn) return;
  e.preventDefault();
  e.stopPropagation();
  const key = btn.dataset.doneKey;
  if (!key) return;
  const before = completed.length;
  completed = completed.filter((c) => c.key !== key);
  if (completed.length === before) return;
  persistCompleted();
  render();
});

// ---- 右键菜单（固定位置 / 关闭悬浮窗）----

const menuEl = document.getElementById("ctx-menu") as HTMLElement;
let menuOpen = false;
/** 菜单挪窗期间（上移→还原）为 true：这期间的位置不是用户放置的，不许落盘 */
let menuMoving = false;
/** 菜单把窗口上移过时记住的原 y（逻辑像素），关闭菜单时还原；没动过为 null */
let menuSavedY: number | null = null;
/** 菜单把窗口临时左移（贴屏幕右边缘）时记住的原 x；没动过为 null */
let menuSavedX: number | null = null;

/**
 * 菜单操作串行化（互斥）：openMenu / closeMenu 各自整段排队执行，绝不交错。
 * 没有它时「菜单开着又右键」会让旧 closeMenu 的还原 setSize 晚于新 openMenu 的
 * 撑高 setSize 生效——菜单被裁、窗口高度错乱，menuMoving 守卫也被破坏（§1.18）。
 * 队列 FIFO 保证「还原」要么整体在新打开之前、要么整体在之后，不可能插进中间。
 */
let menuChain: Promise<void> = Promise.resolve();

function queueMenuOp(op: () => Promise<void>): Promise<void> {
  // 前一段的成败不影响后一段；op 自身不抛，这里再兜一层
  const run = menuChain.then(op, op);
  menuChain = run.catch(() => {});
  return run;
}

/** 打开右键菜单（对外入口：排队串行执行，见 queueMenuOp） */
function openMenu(cx: number, cy: number): Promise<void> {
  return queueMenuOp(() => openMenuImpl(cx, cy));
}

/** 收起右键菜单（对外入口：排队串行执行，见 queueMenuOp） */
function closeMenu(): Promise<void> {
  return queueMenuOp(closeMenuImpl);
}

function renderMenuState() {
  document.getElementById("ctx-pin")!.classList.toggle("checked", pinned);
}

async function openMenuImpl(cx: number, cy: number) {
  // 防重入：菜单开着时再次右键不重新打开——否则 menuSavedY 会被覆写成上移后的 y，
  // closeMenu 还原到错误位置（底边附近的卡片会向上漂移，见 §1.18）
  if (menuOpen) return;
  menuMoving = true; // 从这里到 closeMenu 还原完，窗口的移动都不是用户放置
  renderMenuState();
  menuEl.style.display = "block";
  const mw = Math.ceil(menuEl.offsetWidth);
  const mh = Math.ceil(menuEl.offsetHeight);
  /**
   * 菜单至少要的窗口宽：卡片收缩后窗口可能只剩 56px（只看图标），菜单本身 132px+，
   * 不把窗口撑开菜单就会被窗口边界直接裁掉（右键菜单显示不全）。
   * 名字列打开时 cardW = 240 本来就够宽，needW 退化成 cardW，行为不变。
   */
  const needW = Math.max(cardW, mw + MENU_PAD * 2);
  // 菜单顶边贴光标（Windows 惯例），横向夹在（撑开后的）窗口内
  let mx = Math.min(Math.max(cx, MENU_PAD), Math.max(MENU_PAD, needW - mw - MENU_PAD));
  let my = cy + 2;
  let upShift = 0;
  let leftShift = 0;
  let needH = Math.round(my + mh + MENU_PAD);
  try {
    const mon = await currentMonitor();
    if (mon) {
      const scale = mon.scaleFactor;
      const pos = await win.outerPosition();
      const winTop = pos.y / scale;
      const winLeft = pos.x / scale;
      const cursorY = winTop + cy;
      const screenBottom = (mon.position.y + mon.size.height) / scale;
      if (cursorY + mh + 6 > screenBottom) {
        // 菜单朝下会伸出屏幕底 → 朝上翻：底边贴光标上沿，窗口顶边抬到菜单上方
        const wantTop = cursorY - mh - 6;
        upShift = Math.max(0, winTop - wantTop);
        // 别把窗口抬出屏幕顶
        upShift = Math.min(upShift, winTop - mon.position.y / scale);
        // 窗口上移 upShift 后，同一屏幕位置在窗口里的相对 y 变小
        my = Math.max(MENU_PAD, cursorY - 2 - mh - (winTop - upShift));
        needH = Math.round(my + mh + MENU_PAD);
      }
      // 窗口右边放不下菜单 → 临时把整个窗口左移（卡片会跟着左移一点，只在贴着屏幕右边缘时才发生）
      const screenRight = (mon.position.x + mon.size.width) / scale;
      if (needW > cardW && winLeft + needW > screenRight) {
        leftShift = Math.min(needW - cardW, Math.max(0, winLeft + needW - screenRight));
        // 窗口左移后光标在窗口里的相对 x 变大，菜单跟着挪回光标处
        mx = Math.min(Math.max(cx + leftShift, MENU_PAD), Math.max(MENU_PAD, needW - mw - MENU_PAD));
      }
    }
    if (upShift > 0 || leftShift > 0) {
      const pos = await win.outerPosition();
      const scale = await win.scaleFactor();
      const wx = pos.x / scale;
      const wy = pos.y / scale;
      // 只在还没记过时写入原位置（§1.18）：任何路径都不许把已挪过的坐标当成原位置，
      // 否则 closeMenu 会还原到错处
      if (upShift > 0 && menuSavedY === null) menuSavedY = wy;
      if (leftShift > 0 && menuSavedX === null) menuSavedX = wx;
      await win.setPosition(new LogicalPosition((menuSavedX ?? wx) - leftShift, (menuSavedY ?? wy) - upShift));
    }
    if (needH > expandedH || needW > cardW) {
      await win.setSize(new LogicalSize(needW, Math.max(needH, expandedH)));
    }
  } catch {
    /* 窗口几何操作失败就按原尺寸显示，菜单可能被裁一点，可接受 */
  }
  menuEl.style.left = `${mx}px`;
  menuEl.style.top = `${my}px`;
  menuOpen = true;
}

async function closeMenuImpl() {
  // menuOpen 为 false 但 menuMoving 为 true = 上一次 openMenu 中途失败留下的半开状态，
  // 窗口可能已被上移/撑高：这里同样要做完还原，别把 menuMoving 卡在 true
  if (!menuOpen && !menuMoving) return;
  menuOpen = false;
  menuEl.style.display = "none";
  const savedY = menuSavedY;
  const savedX = menuSavedX;
  menuSavedY = null;
  menuSavedX = null;
  try {
    if (savedY !== null || savedX !== null) {
      const pos = await win.outerPosition();
      const scale = await win.scaleFactor();
      await win.setPosition(new LogicalPosition(savedX ?? pos.x / scale, savedY ?? pos.y / scale));
    }
    await win.setSize(new LogicalSize(cardW, expandedH));
  } catch {
    /* 窗口可能已被销毁（右键 → 关闭悬浮窗） */
  }
  menuMoving = false;
}

document.addEventListener("contextmenu", (e) => {
  // 拦掉 WebView2 自带的右键菜单，换我们自己的两项目录
  e.preventDefault();
  void openMenu(e.clientX, e.clientY).catch((err) => console.warn("打开悬浮窗菜单失败：", err));
});
// 点菜单之外（窗口内的任何地方）收起；点菜单项本身不收（由 click 处理器收）
document.addEventListener("mousedown", (e) => {
  if (menuOpen && !menuEl.contains(e.target as Node)) {
    void closeMenu().catch((err) => console.warn("收起悬浮窗菜单失败：", err));
  }
});
// 光标离开窗口就收起菜单：窗口外点击我们收不到，菜单会一直悬在别的应用上面。
document.addEventListener("mouseleave", () => {
  if (!dragging) void closeMenu().catch((err) => console.warn("收起悬浮窗菜单失败：", err));
});

document.getElementById("ctx-pin")!.addEventListener("click", async () => {
  pinned = !pinned;
  try {
    await api.setWidgetPinned(pinned);
  } catch (e) {
    console.warn("保存固定状态失败：", e);
  }
  await closeMenu();
});
document.getElementById("ctx-exit")!.addEventListener("click", async () => {
  try {
    await api.closeWidget();
  } catch (e) {
    console.warn("关闭悬浮窗失败：", e);
  }
  await closeMenu();
});

// ---- 启动 ----

void Promise.all([
  listen<SessionStatus[]>("bark://sessions", (e) => {
    // 推送负载兜底：null / 非数组忽略（并作废旧拉取），别让坏推送把渲染冻在旧帧
    if (!Array.isArray(e.payload)) {
      console.warn("会话快照负载异常，已忽略：", e.payload);
      return;
    }
    sessionsSeq += 1;
    sessions = e.payload;
    // 会话重新开跑 → 它的完成通知回迁成进行中行（计时从新回合的 started_at 重算）
    dropResumed();
    render();
  }),
  // 全量历史流：只给「手动终止」就地打标用（完成/失败不认它，见 onEvent）
  listen<NormalizedEvent>("bark://event", (e) => onEvent(e.payload)),
  // 真实终态专流：会话表里真有一条在跑的条目被摘掉才发（见 state.rs terminal_real）
  listen<NormalizedEvent>("bark://widget-completed", (e) => onEvent(e.payload, true)),
  // 设置页「显示样例」：插一条不落盘的完成通知（只用于看样式，见 pushPreview）
  listen<CompletedPreview>("bark://completed-preview", (e) => pushPreview(e.payload)),
  // 悬浮窗设置页的改动热更新（Rust 侧 widget::sync 推送，不重建窗口）：显示项、
  // 完成分栏条数/自动关闭/完成时刻、背景与不透明度都在里面
  listen<{ style?: Partial<WidgetStyle> }>("bark://widget-config", (e) => {
    if (!e.payload || typeof e.payload !== "object") {
      console.warn("悬浮窗配置推送负载异常，已忽略：", e.payload);
      return;
    }
    if (e.payload.style) {
      style = { ...style, ...e.payload.style };
      trimCompleted(); // 条数上限被调小 → 旧的完成项当场挤掉
    }
    applyStyle();
    render();
  }),
]).catch((e) => console.warn("订阅悬浮窗事件失败：", e));
void loadSessions().catch((e) => console.warn("拉取会话快照失败：", e));
render();
// 已完成通知要跨重启保留：先把上次的读回来（读失败就空着开始，不挡住渲染）
void loadCompleted();
// 每秒一次：刷新「已用」文字 + 处理完成项的定时自动关闭（只改文字节点，不重建 DOM）
window.setInterval(tick, 1000);
