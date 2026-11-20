<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { listen } from "@tauri-apps/api/event";
import { api, ELAPSED_FORMATS, WIDGET_BACKGROUNDS, type BarkConfig } from "../api";
import { toast } from "../toast";

// 悬浮窗设置页：开关类全在这一档，**即点即存**——
// 后端 save_config 里的 widget::sync 会随即创建 / 销毁 / 热更新悬浮窗（不重建窗口，
// 直接把显示项 / 完成分栏 / 外观推给页面），不设「保存」按钮。

const config = ref<BarkConfig | null>(null);
const loadError = ref("");

/**
 * 显示项的四个开关：全部关掉之后卡片只剩 agent 图标 + 状态灯（「什么都不要文字」就是这一档）。
 * tip 是给「关掉之后还能不能看出在干什么」的解释，收进感叹号里不占宽度。
 */
const SHOW_TOGGLES: { key: "show_name" | "show_state" | "show_elapsed" | "show_dot"; label: string; tip: string }[] = [
  { key: "show_name", label: "显示名称", tip: "会话名 / 工作区名；关掉后只留 agent 图标" },
  { key: "show_state", label: "显示状态文字", tip: "思考中 / 执行工具 / 等待确认 / 任务完成…；关掉后只留状态灯" },
  {
    key: "show_elapsed",
    label: "显示已用时",
    tip: "进行中的行逐秒走，已完成的行定格在完成那一刻；与「显示完成时刻」互不影响",
  },
  { key: "show_dot", label: "显示状态灯", tip: "四态圆点：思考（蓝）/ 等待（橙）/ 完成（绿）/ 失败（红）" },
];

const COMPLETED_KEEP_TIP =
  "任务完成 / 失败后不立刻消失，沉到卡片底部单独一栏：灯转成完成色、用时长定格。" +
  "同一个会话重新开跑时，这条通知回迁成进行中的行，用时从 0 重新算。0 = 不保留（完成即消失）";
const FINISHED_AT_TIP =
  "已完成的行在 agent 图标右边显示几点完成的（HH:MM），进行中的行不显示。" +
  "它和「显示已用时」是两件独立的事，可以同时开：时刻贴图标、用时贴状态灯";

/**
 * 已完成区的三条独立开关：不跟「显示内容」里那四项联动，
 * 因为它们的用途相反——那四项决定「显示多少字」，这三条决定「历史区怎么退后」。
 */
const DONE_ROW_TOGGLES: { key: "done_dot" | "done_dim" | "done_band"; label: string; tip: string }[] = [
  {
    key: "done_dot",
    label: "完成行显示状态灯",
    tip:
      "关掉后：有灯 = 还在跑，没灯 = 已完成——一行里最省事的判据。" +
      "注意它和上面的「显示状态灯」是两个开关：上面的关掉后，「没灯 = 已完成」就不成立（全都没灯了）；" +
      "完成行的灯不论开关都是完成色（绿/红），不会跟着四态跳",
  },
  {
    key: "done_dim",
    label: "完成行淡化",
    tip:
      "整行降到 72% 不透明度，让历史区视觉后退、扫一眼先看到在跑的；鼠标指着哪一行哪一行恢复。" +
      "行高不变，行数多的时候也不会挤",
  },
  {
    key: "done_band",
    label: "完成区分区标记",
    tip:
      "左侧一条 2px 淡竖线 + 与上面列表之间的分隔线加粗，做出「两个区」的台阶感。" +
      "不加文字，因为卡片可能整片关掉了文字——默认关，嫌列表平的时候再开",
  },
];

const ELAPSED_FORMAT_TIP =
  "只改「用了多久」怎么写，不改计时：进行中的行逐秒走，已完成的行定格在完成那一刻。" +
  "换格式不会清零重算；宽度差别也不影响行高（卡片宽度按内容收缩）";

const COMPLETED_DISMISS_TIP =
  "完成通知自动消失的时间；鼠标靠近时行尾的 × 可以立即关掉。0 = 一直留着，只手动关";

const DISMISS_ON_ACTIVATE_TIP =
  "点已完成那条通知的图标、并把对应应用的窗口切到前台之后，这条通知就自动关掉——" +
  "通知的作用本来就是「告诉我它完了，我去看看」，看过了就不必再点 ×。" +
  "切窗口失败时不关（不然点了没反应、通知还消失了）。";

const COMPLETION_GLOW_TIP =
  "真实任务刚完成 / 失败时，新到的那一条完成行亮几轮（整行背景 + 内描边，绿色=完成、红色=失败）。" +
  "只有会话表里真在跑的会话结束才亮；探针、旧回声、子代理完成、重启读回的历史通知都不亮。" +
  "一轮时长与重复轮数在下面两项里调；关掉这个开关就完全没有入场光效。";

const COMPLETION_GLOW_SEC_TIP =
  "一轮亮起再暗下去用几秒（1–10 秒）。太短容易没注意，可以和「重复轮数」配合拉长总时长：" +
  "总时长 = 一轮秒数 × 轮数，默认 2 秒 × 3 轮 = 6 秒。";

const COMPLETION_GLOW_COUNT_TIP =
  "入场光效重复几轮（1–20 轮）。轮数越多，眼睛越容易捕捉到刚完成的那一行；" +
  "总时长 = 一轮秒数 × 轮数。";

const STALE_TIP =
  "agent 进程消失（或心跳停了）之后，超过这个时长没新活动，这条会话就从悬浮窗和面板里消失。" +
  "默认 180 秒（3 分钟）。调小 = 更快清掉僵尸行，代价是长任务的长工具调用可能被误判；" +
  "调大 = 更宽容。环境变量 BARK_STALE_AFTER_MS（毫秒）仍优先于这里";

const QUIET_TIP =
  "超过这个时长没有新活动，就把状态灯转灰、状态文字后面标「静默 N 分」，但行不会消失——" +
  "「静默」只说明没动静，不等于结束（长工具、等待确认都可能是这样）；真的没了由上面的「判死时长」处理。" +
  "0 = 不标记。建议明显小于判死时长";

const TRIPLE_TIP =
  "开着时，在进行中的行上快速连点三下就把这一行收起来（只摘视图，不影响后端会话）——" +
  "会话已经没在跑、灯早就转灰，却要等「判死时长」才消失时，用这个手动收。" +
  "收起来之后那个会话只要又动了（有新心跳），它会自己回来，用时按新回合从 0 重新计。" +
  "关掉后三击什么也不做；两种情况双击行都仍是打开主面板";

const PREVIEW_TIP =
  "往悬浮窗里插一条样例完成通知，只为看清这条通知当前长什么样（图标、完成时刻、用时、状态灯、背景）。" +
  "样例不落盘（重启就没了）、不参与自动关闭、也不占「保留条数」；连点只替换同一条，鼠标靠近行尾点 × 就关掉";

const CLICK_TIP =
  "单击卡片上的 agent 图标，把这个 agent 的桌面窗口提到最前——省得去任务栏里翻。" +
  "只切窗口，不跳会话（会话级深链只有 Codex 支持，其余应用做不到，所以统一按窗口级处理）。" +
  "没启动会直接在卡片上提示；按住图标拖动卡片也不会误触发。关掉后图标就只是图标";

const DOUBLE_TIP =
  "开着的时候要连点两下才切窗口（第一下只算“我点了它”，500 毫秒内第二下才动手）。" +
  "默认关 = 单击就走。单击没反应一般是应用焦点丢在远控/触摸板上，改成双击更稳";

const FONT_TIP =
  "卡片里名字的字号（9–14px）；状态、用时按它成比例缩放，行高不变。" +
  "改完立刻生效，能放下的字变多、放不下的仍然省略";

const FONT_COLOR_TIP =
  "作用在名字与用时这类普通文字上；状态灯和「思考中 / 等待确认」的四态色是语义色，不跟着改。" +
  "留空 = 跟随主题（深色用浅字、浅色用深字），换主题时自动变";

/**
 * 分项不透明度：背景 / 文字 / 图标 / 状态灯各存一个 0–1 的字段，互不影响。
 * 背景那项乘在预设色的 alpha 上，另外三项各自乘在自己那层元素上（见 widget.html 的 --*-o）。
 */
type AlphaKey = "bg_opacity" | "text_opacity" | "icon_opacity" | "dot_opacity" | "faint_opacity";
const ALPHA_DEFAULT: Record<AlphaKey, number> = {
  bg_opacity: 0.92,
  text_opacity: 1,
  icon_opacity: 1,
  dot_opacity: 1,
  faint_opacity: 0.5,
};
const ALPHA_ROWS: { key: AlphaKey; label: string; hint: string }[] = [
  { key: "text_opacity", label: "文字不透明度", hint: "名字 / 状态 / 用时 / 完成时刻一起淡" },
  { key: "icon_opacity", label: "图标不透明度", hint: "只影响 agent 图标，不牵连文字" },
  { key: "dot_opacity", label: "状态灯不透明度", hint: "只影响那盏小圆灯" },
  { key: "faint_opacity", label: "次要文字亮度", hint: "「用时」「完成时刻」这两处小字：100% = 跟名字一样白" },
];

function alphaPct(k: AlphaKey): number {
  return Math.round((config.value?.widget[k] ?? ALPHA_DEFAULT[k]) * 100);
}

const BG_TIP =
  "窗口本身是透明的：卡片底色的不透明度就是「看得见的透明」。渐变预设同样透出桌面，" +
  "不透明度越低越能看见背后的内容";

async function load() {
  loadError.value = "";
  try {
    config.value = await api.getConfig();
  } catch (e) {
    loadError.value = `加载配置失败：${e}`;
  }
}

/**
 * 只落盘，结果用右下角 toast 反馈（与设置页 persist 同一套约定）。
 * 只提交刚改的字段；位置、固定状态和其他设置由后端保留当前值。
 */
async function persist(key: keyof Omit<BarkConfig["widget"], "x" | "y" | "pinned">): Promise<boolean> {
  if (!config.value) return false;
  try {
    await api.saveConfig({ widget: { [key]: config.value.widget[key] } });
    return true;
  } catch (e) {
    toast(`保存失败：${e}`, "error");
    return false;
  }
}

/** 开关类即时保存：失败回滚勾选态，别让界面撒谎 */
async function toggle(key: keyof Omit<BarkConfig["widget"], "x" | "y" | "pinned">, on: boolean) {
  if (!config.value) return;
  const w = config.value.widget;
  if (typeof w[key] !== "boolean") return;
  const before = w[key] as boolean;
  (w[key] as boolean) = on;
  if (!(await persist(key))) (w[key] as boolean) = before;
}

/** 数字输入：夹紧到 [min,max] 并立刻回显（输入框里不留一个没存下的数） */
async function changeNum(
  key: "completed_keep" | "completed_dismiss_sec" | "quiet_after_sec" | "completion_glow_sec" | "completion_glow_count",
  e: Event,
  min: number,
  max: number,
) {
  const w = config.value?.widget;
  if (!w) return;
  const el = e.target as HTMLInputElement;
  const before = w[key];
  const raw = Number(el.value);
  const next = Number.isFinite(raw) ? Math.min(max, Math.max(min, Math.round(raw))) : before;
  w[key] = next;
  el.value = String(next);
  if (next === before) return;
  if (!(await persist(key))) w[key] = before;
}

/**
 * 判死时长：不在 widget 段里（它管的是会话本身，不是外观），所以单独提交 session 段。
 * 夹到 5–3600 秒，与后端 state.rs 的 STALE_MIN_MS / STALE_MAX_MS 一致——两端夹的是同一个区间，
 * 免得界面显示一个后端不肯用的值
 */
async function changeStaleSec(e: Event) {
  const cfg = config.value;
  if (!cfg) return;
  const el = e.target as HTMLInputElement;
  const before = cfg.session.stale_after_sec;
  const raw = Number(el.value);
  const next = Number.isFinite(raw) ? Math.min(3600, Math.max(5, Math.round(raw))) : before;
  cfg.session.stale_after_sec = next;
  el.value = String(next);
  if (next === before) return;
  try {
    await api.saveConfig({ session: { stale_after_sec: next } });
  } catch (err) {
    cfg.session.stale_after_sec = before;
    el.value = String(before);
    toast(`保存失败：${err}`, "error");
  }
}

/** 用时格式：单选卡片，立刻存（失败回滚到原来那一档） */
async function setElapsedFormat(id: string) {
  const w = config.value?.widget;
  if (!w || w.elapsed_format === id) return;
  const before = w.elapsed_format;
  w.elapsed_format = id;
  if (!(await persist("elapsed_format"))) w.elapsed_format = before;
}

/** 字号：夹到 9–14（半像素粒度）再存，输入框回显的就是最终落盘值 */
async function changeFontSize(e: Event) {
  const w = config.value?.widget;
  if (!w) return;
  const el = e.target as HTMLInputElement;
  const before = w.font_size;
  const raw = Number(el.value);
  const next = Number.isFinite(raw) ? Math.min(14, Math.max(9, Math.round(raw * 2) / 2)) : before;
  w.font_size = next;
  el.value = String(next);
  if (next === before) return;
  if (!(await persist("font_size"))) w.font_size = before;
}

async function setFontColor(e: Event) {
  const w = config.value?.widget;
  if (!w) return;
  const before = w.font_color;
  w.font_color = (e.target as HTMLInputElement).value;
  if (w.font_color === before) return;
  if (!(await persist("font_color"))) w.font_color = before;
}

/** 清空字体颜色 = 跟随主题（深色 / 浅色各有一套默认字色） */
async function clearFontColor() {
  const w = config.value?.widget;
  if (!w || !w.font_color) return;
  const before = w.font_color;
  w.font_color = "";
  if (!(await persist("font_color"))) w.font_color = before;
}

/** 「显示样例」：让后端插一条样例行（不落盘、不自动关、可点 × 关掉） */
async function previewCompleted() {
  try {
    await api.previewWidgetCompleted();
  } catch (e) {
    toast(`插入样例失败：${e}`, "error");
  }
}

async function setBackground(id: string) {
  const w = config.value?.widget;
  if (!w || w.bg === id) return;
  const before = w.bg;
  w.bg = id;
  if (!(await persist("bg"))) w.bg = before;
}

async function setAlpha(k: AlphaKey, e: Event) {
  const w = config.value?.widget;
  if (!w) return;
  const before = w[k];
  const pct = Number((e.target as HTMLInputElement).value);
  w[k] = Number.isFinite(pct) ? Math.min(1, Math.max(0, Math.round(pct) / 100)) : before;
  if (w[k] === before) return;
  if (!(await persist(k))) w[k] = before;
}

async function setCustomColor(e: Event) {
  const w = config.value?.widget;
  if (!w) return;
  const before = w.bg_custom;
  w.bg_custom = (e.target as HTMLInputElement).value;
  if (w.bg_custom === before) return;
  if (!(await persist("bg_custom"))) w.bg_custom = before;
}

// 悬浮窗右键「关闭悬浮窗」时本页可能正开着：同步勾选态，别让界面撒谎
let unlistenWidgetClosed: (() => void) | null = null;
/** 卸载标志：listen 的 promise 落定前组件可能已经卸载（注册竞态），
 *  resolve 时若已卸载就立即 unlisten，否则这条监听会永久泄漏在窗口里（code-review §2.16） */
let cancelled = false;

onMounted(() => {
  load();
  cancelled = false;
  listen("bark://widget-closed", () => {
    if (config.value) config.value.widget.enabled = false;
  })
    .then((fn) => {
      if (cancelled) {
        fn(); // 注册完成前已卸载：拿到 unlisten 立即解绑，别泄漏
        return;
      }
      unlistenWidgetClosed = fn;
    })
    .catch((e) => console.warn("订阅悬浮窗关闭事件失败：", e));
});

onUnmounted(() => {
  cancelled = true;
  unlistenWidgetClosed?.();
  unlistenWidgetClosed = null;
});
</script>

<template>
  <div v-if="config">
    <div class="between mb-14">
      <h1 class="page-title">悬浮窗</h1>
      <span class="hint">设置即时生效，无需保存</span>
    </div>

    <!-- 与设置页同一套「开关类设置行」（.setting-row，样式在 style.css） -->
    <div class="card">
      <div class="setting-row">
        <div class="setting-text">
          <span class="setting-label">启用</span>
        </div>
        <label class="switch">
          <input
            type="checkbox"
            :checked="config.widget.enabled"
            @change="toggle('enabled', ($event.target as HTMLInputElement).checked)"
          />
          <span class="track"></span>
        </label>
      </div>
    </div>

    <div class="group-title">显示内容</div>
    <div class="card">
      <div v-for="t in SHOW_TOGGLES" :key="t.key" class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">{{ t.label }}</span>
            <span v-tooltip="t.tip" class="help-mark" role="img" :aria-label="t.tip">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <label class="switch">
          <input
            type="checkbox"
            :checked="config.widget[t.key]"
            @change="toggle(t.key, ($event.target as HTMLInputElement).checked)"
          />
          <span class="track"></span>
        </label>
      </div>
      <div class="hint mt-12">四项全关 = 只剩 agent 图标与状态灯（已完成行的完成时刻另有开关）。</div>
      <!--
        用时格式：五个单选卡片，样例直接用该格式渲染的数字，选之前就能看出宽度差。
        与上面四项独立——关掉「显示已用时」后这里选什么都不显示文字，但设置会留着。
      -->
      <div class="setting-row mt-12">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">用时格式</span>
            <span v-tooltip="ELAPSED_FORMAT_TIP" class="help-mark" role="img" :aria-label="ELAPSED_FORMAT_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
          <span class="hint">进行中的行逐秒走，已完成的行定格；换格式不会重新计时</span>
        </div>
      </div>
      <div class="fmt-grid">
        <button
          v-for="f in ELAPSED_FORMATS"
          :key="f.id"
          type="button"
          class="fmt-opt"
          :class="{ 'is-active': config.widget.elapsed_format === f.id }"
          :title="f.tip"
          @click="setElapsedFormat(f.id)"
        >
          <span class="fmt-sample">{{ f.sample }}</span>
          <span class="fmt-name">{{ f.name }}</span>
        </button>
      </div>
    </div>

    <div class="group-title">已完成</div>
    <div class="card">
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">保留条数</span>
            <span v-tooltip="COMPLETED_KEEP_TIP" class="help-mark" role="img" :aria-label="COMPLETED_KEEP_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <div class="input-group input-tiny">
          <input
            type="number"
            min="0"
            max="20"
            :value="config.widget.completed_keep"
            @change="changeNum('completed_keep', $event, 0, 20)"
          />
          <span class="input-unit">条</span>
        </div>
      </div>
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">自动关闭</span>
            <span v-tooltip="COMPLETED_DISMISS_TIP" class="help-mark" role="img" :aria-label="COMPLETED_DISMISS_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <div class="input-group input-tiny">
          <input
            type="number"
            min="0"
            max="3600"
            step="5"
            :value="config.widget.completed_dismiss_sec"
            @change="changeNum('completed_dismiss_sec', $event, 0, 3600)"
          />
          <span class="input-unit">秒</span>
        </div>
      </div>
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">点图标后自动关闭</span>
            <span
              v-tooltip="DISMISS_ON_ACTIVATE_TIP"
              class="help-mark"
              role="img"
              :aria-label="DISMISS_ON_ACTIVATE_TIP"
            >
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <label class="switch">
          <input
            type="checkbox"
            :checked="config.widget.dismiss_on_activate"
            @change="toggle('dismiss_on_activate', ($event.target as HTMLInputElement).checked)"
          />
          <span class="track"></span>
        </label>
      </div>
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">显示完成时刻</span>
            <span v-tooltip="FINISHED_AT_TIP" class="help-mark" role="img" :aria-label="FINISHED_AT_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <label class="switch">
          <input
            type="checkbox"
            :checked="config.widget.show_finished_at"
            @change="toggle('show_finished_at', ($event.target as HTMLInputElement).checked)"
          />
          <span class="track"></span>
        </label>
      </div>
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">完成入场光效</span>
            <span v-tooltip="COMPLETION_GLOW_TIP" class="help-mark" role="img" :aria-label="COMPLETION_GLOW_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <label class="switch">
          <input
            type="checkbox"
            :checked="config.widget.completion_glow"
            @change="toggle('completion_glow', ($event.target as HTMLInputElement).checked)"
          />
          <span class="track"></span>
        </label>
      </div>
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">光效一轮时长</span>
            <span v-tooltip="COMPLETION_GLOW_SEC_TIP" class="help-mark" role="img" :aria-label="COMPLETION_GLOW_SEC_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <div class="input-group input-tiny">
          <input
            type="number"
            min="1"
            max="10"
            :value="config.widget.completion_glow_sec"
            @change="changeNum('completion_glow_sec', $event, 1, 10)"
          />
          <span class="input-unit">秒</span>
        </div>
      </div>
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">光效重复轮数</span>
            <span
              v-tooltip="COMPLETION_GLOW_COUNT_TIP"
              class="help-mark"
              role="img"
              :aria-label="COMPLETION_GLOW_COUNT_TIP"
            >
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <div class="input-group input-tiny">
          <input
            type="number"
            min="1"
            max="20"
            :value="config.widget.completion_glow_count"
            @change="changeNum('completion_glow_count', $event, 1, 20)"
          />
          <span class="input-unit">轮</span>
        </div>
      </div>
      <div v-for="t in DONE_ROW_TOGGLES" :key="t.key" class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">{{ t.label }}</span>
            <span v-tooltip="t.tip" class="help-mark" role="img" :aria-label="t.tip">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <label class="switch">
          <input
            type="checkbox"
            :checked="config.widget[t.key]"
            @change="toggle(t.key, ($event.target as HTMLInputElement).checked)"
          />
          <span class="track"></span>
        </label>
      </div>
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">显示样例</span>
            <span v-tooltip="PREVIEW_TIP" class="help-mark" role="img" :aria-label="PREVIEW_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <button class="ghost" :disabled="!config.widget.enabled" @click="previewCompleted">插一条</button>
      </div>
    </div>

    <div class="group-title">交互</div>
    <div class="card">
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">点击图标切换到前台</span>
            <span v-tooltip="CLICK_TIP" class="help-mark" role="img" :aria-label="CLICK_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <label class="switch">
          <input
            type="checkbox"
            :checked="config.widget.click_activate"
            @change="toggle('click_activate', ($event.target as HTMLInputElement).checked)"
          />
          <span class="track"></span>
        </label>
      </div>
      <div class="hint mt-12">单击图标 = 把那个应用的窗口提到最前；没启动会在卡片上提示。拖动卡片不会误触发。</div>
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">需要双击</span>
            <span v-tooltip="DOUBLE_TIP" class="help-mark" role="img" :aria-label="DOUBLE_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <label class="switch">
          <input
            type="checkbox"
            :checked="config.widget.activate_on_double"
            @change="toggle('activate_on_double', ($event.target as HTMLInputElement).checked)"
          />
          <span class="track"></span>
        </label>
      </div>
      <div class="hint mt-12">「需要双击」只在「点击图标切换到前台」开着时有用。</div>
    </div>

    <!--
      会话过期：管的是「一条会话什么时候算没了 / 什么时候算没动静」，不是外观。
      判死时长在 session 段，静默提醒在 widget 段（它只是给行加个灰标记，属于显示）。
    -->
    <div class="group-title">会话过期</div>
    <div class="card">
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">判死时长</span>
            <span v-tooltip="STALE_TIP" class="help-mark" role="img" :aria-label="STALE_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
          <span class="hint">没活动超过这么久，会话行就从窗口里移除</span>
        </div>
        <div class="input-group input-tiny">
          <input
            type="number"
            min="5"
            max="3600"
            step="30"
            :value="config.session.stale_after_sec"
            @change="changeStaleSec($event)"
          />
          <span class="input-unit">秒</span>
        </div>
      </div>
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">静默提醒</span>
            <span v-tooltip="QUIET_TIP" class="help-mark" role="img" :aria-label="QUIET_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
          <span class="hint">没活动超过这么久：灯转灰 + 标「静默 N 分」，行不消失</span>
        </div>
        <div class="input-group input-tiny">
          <input
            type="number"
            min="0"
            max="3600"
            step="30"
            :value="config.widget.quiet_after_sec"
            @change="changeNum('quiet_after_sec', $event, 0, 3600)"
          />
          <span class="input-unit">秒</span>
        </div>
      </div>
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">三击移除静默任务</span>
            <span v-tooltip="TRIPLE_TIP" class="help-mark" role="img" :aria-label="TRIPLE_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
          <span class="hint">在悬浮窗的行上快点三下 → 把这一行收起来（不用等判死）</span>
        </div>
        <label class="switch">
          <input
            type="checkbox"
            :checked="config.widget.triple_click_hide"
            @change="toggle('triple_click_hide', ($event.target as HTMLInputElement).checked)"
          />
          <span class="track"></span>
        </label>
      </div>
      <div class="hint mt-12">0 = 不标记；建议明显小于判死时长（默认 120 秒 / 180 秒）。</div>
    </div>

    <div class="group-title">状态灯</div>
    <div class="card">
      <div class="lamp-legend">
        <span class="lamp-item"><i class="lamp-dot thinking"></i>在跑</span>
        <span class="lamp-item"><i class="lamp-dot waiting"></i>等你确认</span>
        <span class="lamp-item"><i class="lamp-dot completed"></i>完成</span>
        <span class="lamp-item"><i class="lamp-dot failed"></i>失败</span>
        <span class="lamp-item"><i class="lamp-dot quiet"></i>静默</span>
      </div>
      <div class="hint mt-12">
        灰灯 = 这个会话已经超过上面「静默提醒」的秒数没有任何动静，但行还留在卡片上
        （可能只是长工具在跑，或在等你确认）。想让它现在消失：在那个行上快点三下；
        什么都不做的话，到「判死时长」它会自己移除。之后真有心跳回来，灯会重新变蓝并从 0 计时。
      </div>
    </div>

    <div class="group-title">外观</div>
    <div class="card">
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">背景</span>
            <span v-tooltip="BG_TIP" class="help-mark" role="img" :aria-label="BG_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
      </div>
      <div class="bg-grid">
        <button
          v-for="b in WIDGET_BACKGROUNDS"
          :key="b.id"
          type="button"
          class="bg-opt"
          :class="{ 'is-active': config.widget.bg === b.id }"
          :title="b.label"
          @click="setBackground(b.id)"
        >
          <span class="bg-swatch" :style="{ background: b.swatch }"></span>
          <span class="bg-name">{{ b.label }}</span>
        </button>
      </div>
      <div v-if="config.widget.bg === 'custom'" class="setting-row mt-12">
        <div class="setting-text">
          <span class="setting-label">自定义颜色</span>
        </div>
        <input
          type="color"
          class="color-input"
          :value="config.widget.bg_custom"
          @change="setCustomColor($event)"
        />
      </div>
      <div class="setting-row mt-12">
        <div class="setting-text">
          <span class="setting-label">背景不透明度</span>
          <span class="hint">越低越透，桌面的东西会更明显</span>
        </div>
        <div class="opacity-cell">
          <input
            type="range"
            class="opacity-range"
            min="0"
            max="100"
            step="5"
            :value="alphaPct('bg_opacity')"
            @change="setAlpha('bg_opacity', $event)"
          />
          <span class="hint opacity-val">{{ alphaPct("bg_opacity") }}%</span>
        </div>
      </div>
      <div v-for="a in ALPHA_ROWS" :key="a.key" class="setting-row mt-12">
        <div class="setting-text">
          <span class="setting-label">{{ a.label }}</span>
          <span class="hint">{{ a.hint }}</span>
        </div>
        <div class="opacity-cell">
          <input
            type="range"
            class="opacity-range"
            min="0"
            max="100"
            step="5"
            :value="alphaPct(a.key)"
            @change="setAlpha(a.key, $event)"
          />
          <span class="hint opacity-val">{{ alphaPct(a.key) }}%</span>
        </div>
      </div>
      <div class="setting-row mt-12">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">字号</span>
            <span v-tooltip="FONT_TIP" class="help-mark" role="img" :aria-label="FONT_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <div class="input-group input-tiny">
          <input
            type="number"
            min="9"
            max="14"
            step="0.5"
            :value="config.widget.font_size"
            @change="changeFontSize($event)"
          />
          <span class="input-unit">px</span>
        </div>
      </div>
      <div class="setting-row">
        <div class="setting-text">
          <div class="label-line">
            <span class="setting-label label-text">字体颜色</span>
            <span v-tooltip="FONT_COLOR_TIP" class="help-mark" role="img" :aria-label="FONT_COLOR_TIP">
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <circle cx="8" cy="8" r="6.1" />
                <path d="M8 4.9v4" />
                <circle class="dot" cx="8" cy="11.1" r="0.9" />
              </svg>
            </span>
          </div>
        </div>
        <div class="font-color-cell">
          <input
            type="color"
            class="color-input"
            :value="config.widget.font_color || '#e8e8ea'"
            @change="setFontColor($event)"
          />
          <button class="ghost" :disabled="!config.widget.font_color" @click="clearFontColor">跟随主题</button>
        </div>
      </div>
    </div>
  </div>

  <div v-else-if="loadError" class="empty">
    {{ loadError }}
    <div class="mt-12"><button class="ghost" @click="load">重试</button></div>
  </div>
  <div v-else class="empty">加载配置中…</div>
</template>

<style scoped>
/* 背景色卡：三列铺满（8 个预设 → 3+3+2），色块本身是「卡片底色的样子」 */
.bg-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 8px;
  padding-bottom: 4px;
}
.bg-opt {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 4px;
  padding: 4px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: transparent;
  color: var(--muted);
  font-family: inherit;
  font-size: 11px;
  cursor: default;
}
.bg-opt:hover { border-color: var(--field-border-hover, var(--border)); }
/* 选中态：品牌色描边 + 文字转正色（不靠色块本身分辨，深浅背景都能看出选中） */
.bg-opt.is-active { border-color: var(--brand); color: var(--text); box-shadow: var(--focus-ring); }
.bg-swatch {
  width: 100%;
  height: 22px;
  border-radius: 5px;
  border: 1px solid var(--border);
}
.bg-name { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 100%; }

.color-input {
  width: 48px;
  height: var(--control-h, 28px);
  padding: 2px;
  border: 1px solid var(--border);
  border-radius: 6px;
  background: var(--panel-2, transparent);
}

.opacity-cell { display: flex; align-items: center; gap: 8px; }
.opacity-range { width: 120px; accent-color: var(--brand); }
.opacity-val { min-width: 34px; text-align: right; font-variant-numeric: tabular-nums; }
/* 用时格式：五个横排卡片，卡片里直接画该格式的样例数字（宽度差一眼可见） */
.fmt-grid {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  padding-bottom: 4px;
}
.fmt-opt {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 2px;
  min-width: 64px;
  padding: 5px 8px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: transparent;
  color: var(--muted);
  font-family: inherit;
  cursor: default;
}
.fmt-opt:hover { border-color: var(--field-border-hover, var(--border)); }
.fmt-opt.is-active { border-color: var(--brand); color: var(--text); box-shadow: var(--focus-ring); }
.fmt-sample {
  font-size: 13px;
  font-variant-numeric: tabular-nums;
  color: inherit;
}
.fmt-name { font-size: 10.5px; white-space: nowrap; }

.font-color-cell {
  display: flex;
  align-items: center;
  gap: 8px;
}

.lamp-legend { display: flex; flex-wrap: wrap; gap: 10px 20px; }
.lamp-item {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  font-size: 12px;
  color: var(--text);
}
.lamp-dot {
  width: 9px;
  height: 9px;
  border-radius: 50%;
  display: inline-block;
  flex-shrink: 0;
}
.lamp-dot.thinking { background: #4493f8; }
.lamp-dot.waiting { background: #f0883e; }
.lamp-dot.completed { background: #3fb950; }
.lamp-dot.failed { background: #f85149; }
.lamp-dot.quiet { background: #8b8b93; }
</style>
