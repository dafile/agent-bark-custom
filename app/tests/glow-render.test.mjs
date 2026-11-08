import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import ts from "typescript";

// 用假 DOM 直接跑真实的 glow.ts render：锁住「这一帧不放全屏特效时，上一场
// 终态残留的 #burst.on 必须被清掉」。桌面像素采样会被别的窗口污染，这里只在
// DOM class 层面断言，结果确定、可复现。
function glow() {
  const source = readFileSync(new URL("../src/glow.ts", import.meta.url), "utf8");
  const compiled = ts.transpileModule(source + "\nexport { render };", {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;

  const cls = () => {
    const set = new Set();
    return { add: (c) => set.add(c), remove: (c) => set.delete(c), contains: (c) => set.has(c) };
  };
  const el = () => ({
    classList: cls(), dataset: {}, style: { setProperty() {}, transition: "" },
    offsetWidth: 0, querySelector: () => null,
  });
  const root = el();
  const burstEl = el();
  const timers = new Map();
  let timerId = 0;
  let handler;
  const win = {
    __GLOW_INIT__: undefined, __GLOW_INIT_SNAPSHOT__: undefined,
    innerHeight: 1080, screen: { height: 1080 },
    setTimeout: (fn) => { const id = ++timerId; timers.set(id, fn); return id; },
    clearTimeout: (id) => timers.delete(id),
    addEventListener: () => {},
  };
  const sandbox = {
    exports: {},
    require: (id) => {
      if (id === "@tauri-apps/api/event") {
        return { listen: async (_name, cb) => { handler = cb; return () => {}; } };
      }
      throw new Error("Unexpected import: " + id);
    },
    document: { getElementById: (id) => (id === "glow" ? root : burstEl) },
    window: win, console,
    cancelAnimationFrame: () => {}, requestAnimationFrame: () => 0,
  };
  runInNewContext(compiled, sandbox);
  return {
    render: sandbox.exports.render,
    push: (payload) => handler({ payload }),
    root, burstEl,
    fireTimers: () => { for (const fn of [...timers.values()]) fn(); timers.clear(); },
  };
}

const base = {
  state: "running", color: "#4493f8", edge: false, effect: "breathing", sides: "all",
  restart_edge: false, speed: "1.00", intensity: "1.00", hold_ms: 0, width: 3,
  radius: 16, opacity: 1, fullscreen: false, fullscreen_effect: "fog", burst: 1,
  burst_ms: 3000, burst_count: 4, burst_color: "#4493f8",
};

test("发起会话（思考两行选无）不重放上一场完成残留的全屏特效", () => {
  const g = glow();
  // 上一场完成：scan 特效；终态 hold 到点只摘 #glow.on，#burst.on 挂在 DOM 上
  g.push({ ...base, state: "completed", fullscreen: true, fullscreen_effect: "scan", burst: 1, hold_ms: 12000 });
  assert.equal(g.burstEl.classList.contains("on"), true, "完成特效正在播");
  assert.equal(g.burstEl.dataset.effect, "scan");
  g.fireTimers(); // 淡出：旧实现只摘 root.on
  assert.equal(g.root.classList.contains("on"), false);
  assert.equal(g.burstEl.classList.contains("on"), true, "淡出不摘 #burst.on —— 残留的根因");

  // 新会话：思考行 edge=none / fullscreen=none → 两个通道都不亮
  g.push({ ...base, state: "running", burst: 2, edge: false, fullscreen: false });
  assert.equal(g.burstEl.classList.contains("on"), false, "不放特效时必须收掉残留的 .on");
  assert.equal(g.root.classList.contains("on"), false, "两个通道都不亮 → 覆盖层收起");
  assert.equal(g.burstEl.dataset.effect, "scan", "不该把 data-effect 改成 fog 去命中旧 .on 的规则");
});

test("正常完成特效照常播放；同序号重推不打断", () => {
  const g = glow();
  g.push({ ...base, state: "completed", fullscreen: true, fullscreen_effect: "scan", burst: 1, hold_ms: 12000 });
  assert.equal(g.burstEl.classList.contains("on"), true);
  assert.equal(g.burstEl.dataset.effect, "scan");
  assert.equal(g.root.classList.contains("on"), true);
  g.push({ ...base, state: "completed", fullscreen: true, fullscreen_effect: "scan", burst: 1, hold_ms: 12000 });
  assert.equal(g.burstEl.classList.contains("on"), true, "同序号补发不重放、也不掐断");
});

test("空闲与「两通道都不亮」都彻底清场", () => {
  const g = glow();
  g.push({ ...base, state: "completed", fullscreen: true, burst: 1, hold_ms: 12000 });
  g.push({ ...base, state: "idle", burst: 2, fullscreen: false });
  assert.equal(g.root.classList.contains("on"), false);
  assert.equal(g.burstEl.classList.contains("on"), false);

  const g2 = glow();
  g2.push({ ...base, state: "running", burst: 1, edge: false, fullscreen: false });
  assert.equal(g2.root.classList.contains("on"), false);
  assert.equal(g2.burstEl.classList.contains("on"), false);
});

test("边缘要亮、全屏选无时只亮边缘且清掉旧特效残留", () => {
  const g = glow();
  g.push({ ...base, state: "completed", fullscreen: true, fullscreen_effect: "scan", burst: 1, hold_ms: 12000 });
  g.push({ ...base, state: "running", burst: 2, edge: true, fullscreen: false });
  assert.equal(g.burstEl.classList.contains("on"), false, "全屏选无 → 收掉残留");
  assert.equal(g.root.classList.contains("on"), true, "边缘仍要亮");
  assert.equal(g.root.dataset.edge, "on");
});
