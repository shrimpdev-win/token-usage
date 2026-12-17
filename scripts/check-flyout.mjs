/* global Image, document, window, innerHeight */
// After build:ui: node scripts/check-flyout.mjs OUTPUT_DIRECTORY [actualWidthxHeight] [dist] [--reproduce|--review|--extra-only|--controls]
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:http";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { extname, join, resolve, sep } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { installFixture } from "./flyout-fixture.mjs";
import { measureFlyout } from "./measure.mjs";
import { checkControls } from "./check-controls.mjs";
import { checkSetup } from "./check-setup.mjs";

const [, , destination, size = "400x320", build = "dist", flag] = process.argv;
assert.ok(destination && /^\d+x\d+$/.test(size), "Pass an output directory and the measured client size");
const out = resolve(destination),
  dist = resolve(build),
  before = flag === "--reproduce";
// Fast rerun of the same DOM and interaction checks after reviewing screenshots.
const metricsOnly = process.env.FLYOUT_METRICS_ONLY === "1";
await mkdir(out, { recursive: true });
const profile = await mkdtemp(join(tmpdir(), "flyout-layout-"));
const mime = {
  ".css": "text/css",
  ".js": "application/javascript",
  ".html": "text/html",
  ".svg": "image/svg+xml",
  ".png": "image/png",
};
const server = createServer(async (req, res) => {
  const pathname = new URL(req.url, "http://localhost").pathname;
  const file = resolve(dist, "." + (pathname === "/" ? "/index.html" : pathname));
  if (!file.startsWith(dist + sep)) {
    res.writeHead(404).end();
    return;
  }
  try {
    const data = await readFile(file);
    res.writeHead(200, { "Content-Type": mime[extname(file)] || "application/octet-stream" }).end(data);
  } catch {
    res.writeHead(404).end();
  }
});
server.listen(0, "127.0.0.1");
await once(server, "listening");
const edge = spawn(
  process.env.EDGE_BINARY || "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
  [
    "--headless=new",
    "--disable-background-networking",
    "--disable-sync",
    "--no-first-run",
    "--remote-debugging-port=0",
    "--user-data-dir=" + profile,
    "about:blank",
  ],
  { windowsHide: true, stdio: "ignore" },
);
let ws, send;
const results = [];
const browserErrors = [];
async function until(check, label) {
  for (let n = 0; n < 100; n++) {
    const v = await check();
    if (v) return v;
    await sleep(70);
  }
  throw Error("Timed out waiting for " + label);
}
// Stitch the new, visible part of each real viewport capture. Preserve the top chrome,
// bottom controls and footer once. No offscreen DOM is redrawn for the screenshot.
// Only the scrolling column right of the fixed rail is stitched: the rail is drawn once,
// its top group at the top and its bottom group at the bottom, like a taller window.
async function stitch(frames, geometry) {
  const { bottom, positions, left = 0, railSplit = 0 } = geometry;
  const images = await Promise.all(
    frames.map(async (b64) => {
      const img = new Image();
      img.src = "data:image/png;base64," + b64;
      await img.decode();
      return img;
    }),
  );
  const canvas = document.createElement("canvas"),
    img = images[0];
  canvas.width = img.width;
  canvas.height = img.height + positions.at(-1);
  const ctx = canvas.getContext("2d");
  const width = img.width - left;
  ctx.drawImage(img, left, 0, width, img.height, left, 0, width, img.height);
  if (left > 0) {
    const split = Math.min(Math.max(railSplit, 0), img.height);
    // Rail background (with its border) between the groups, from its bottom padding row.
    ctx.drawImage(img, 0, img.height - 3, left, 1, 0, 0, left, canvas.height);
    ctx.drawImage(img, 0, 0, left, split, 0, 0, left, split);
    ctx.drawImage(
      img,
      0,
      split,
      left,
      img.height - split,
      0,
      canvas.height - (img.height - split),
      left,
      img.height - split,
    );
  }
  for (let i = 1; i < images.length; i++) {
    const dy = positions[i] - positions[i - 1];
    ctx.drawImage(images[i], left, bottom - dy, width, dy, left, bottom + positions[i - 1], width, dy);
  }
  if (positions.at(-1))
    ctx.drawImage(
      images.at(-1),
      left,
      bottom,
      width,
      img.height - bottom,
      left,
      bottom + positions.at(-1),
      width,
      img.height - bottom,
    );
  return canvas.toDataURL("image/png").split(",")[1];
}
try {
  const port = await until(async () => {
    try {
      return (await readFile(join(profile, "DevToolsActivePort"), "utf8")).split(/\r?\n/)[0];
    } catch {
      return null;
    }
  }, "Edge");
  const page = (await (await fetch("http://127.0.0.1:" + port + "/json/list")).json()).find(
    (p) => p.type === "page",
  );
  ws = new WebSocket(page.webSocketDebuggerUrl);
  await once(ws, "open");
  const pending = new Map();
  let id = 0;
  ws.addEventListener("close", () => {
    for (const waiter of pending.values()) waiter.reject(Error("Browser connection closed"));
    pending.clear();
  });
  ws.onmessage = (e) => {
    const m = JSON.parse(e.data);
    if (m.method === "Runtime.exceptionThrown")
      browserErrors.push(m.params.exceptionDetails.exception?.description ?? m.params.exceptionDetails.text);
    if (m.method === "Runtime.consoleAPICalled" && m.params.type === "error")
      browserErrors.push(m.params.args.map((a) => a.value ?? a.description).join(" "));
    if (
      m.method === "Network.responseReceived" &&
      m.params.response.status >= 400 &&
      m.params.response.url.startsWith("http://127.0.0.1:")
    )
      browserErrors.push(m.params.response.status + " " + m.params.response.url);
    const waiter = pending.get(m.id);
    if (waiter) {
      pending.delete(m.id);
      if (m.error) waiter.reject(Error(m.error.message));
      else waiter.resolve(m.result);
    }
  };
  send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      pending.set(++id, { resolve, reject });
      ws.send(JSON.stringify({ id, method, params }));
    });
  const ev = async (expression) => {
    const v = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (v.exceptionDetails) throw Error(v.exceptionDetails.exception?.description || v.exceptionDetails.text);
    return v.result.value;
  };
  const settle = () => ev("new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r(true))))");
  const click = async (sel) => {
    await until(() => ev("!!document.querySelector(" + JSON.stringify(sel) + ")"), sel);
    await ev("document.querySelector(" + JSON.stringify(sel) + ").click()");
    await settle();
  };
  const navigate = (tab) => click('[data-tab="' + tab + '"]');
  const fixture = async (state, lang) => {
    await ev("window.fixture.set(" + JSON.stringify(state) + "," + JSON.stringify(lang) + ")");
    await settle();
  };
  const base = "http://127.0.0.1:" + server.address().port + "/";
  await send("Runtime.enable");
  await send("Network.enable");
  await send("Page.enable");
  // Keep each fixture at its final visual state, including across theme changes.
  const setCaptureMedia = (features = []) =>
    send("Emulation.setEmulatedMedia", {
      features: [{ name: "prefers-reduced-motion", value: "reduce" }, ...features],
    });
  await setCaptureMedia();
  await send("Page.addScriptToEvaluateOnNewDocument", { source: "(" + installFixture.toString() + ")()" });
  async function load(hash = "") {
    await send("Page.navigate", { url: base + "?load=" + Date.now() + "#" + hash });
    await until(
      () => ev(hash ? '!!document.querySelector("main")' : '!!document.querySelector("[role=tabpanel]")'),
      "rendered page",
    );
    await settle();
  }
  async function capture(key, required = []) {
    for (const selector of required)
      assert.ok(
        await ev("!!document.querySelector(" + JSON.stringify(selector) + ")"),
        key + " requires " + selector,
      );
    const stats = await ev("(" + measureFlyout.toString() + ")()");
    const panelText = await ev(
      "(document.querySelector('dialog[open]') ?? document.querySelector('main')).innerText",
    );
    const record = (positions) => {
      results.push({ key, ...stats, scroll: positions, required, panelText });
      if (stats.failures.length)
        console.log(key, stats.failures.length, JSON.stringify(stats.failures.slice(0, 3)));
    };
    if (metricsOnly) {
      record([]);
      return;
    }
    const info = await ev(
      "(" +
        function () {
          const modal = document.querySelector("dialog[open]"),
            panel =
              modal?.firstElementChild ??
              document.querySelector("[role=tabpanel]") ??
              document.querySelector("[data-onboarding]");
          window.layoutScroller = panel;
          if (!panel) return { top: 0, bottom: innerHeight, max: 0 };
          panel.scrollTop = 0;
          // Scroll-edge shadows and the scrollbar belong to the live viewport, not the stitched
          // page: hide them while capturing so bands join without seams or repeated thumbs.
          if (panel.scrollHeight > panel.clientHeight) {
            window.layoutCaptureStyle = [panel.style.boxShadow, panel.style.scrollbarWidth];
            panel.style.boxShadow = "none";
            panel.style.scrollbarWidth = "none";
          }
          const r = panel.getBoundingClientRect();
          const pinned = modal ? 0 : (panel.querySelector(".sticky")?.getBoundingClientRect().height ?? 0);
          // A dialog covers the rail with its backdrop: stitch the full width there.
          const rail = modal ? null : document.querySelector(".rail");
          const split = rail?.querySelector(".rail-bottom > .rail-sep")?.getBoundingClientRect().top;
          return {
            top: Math.ceil(r.top),
            bottom: Math.floor(r.bottom - pinned),
            max: panel.scrollHeight - panel.clientHeight,
            left: rail ? Math.ceil(rail.getBoundingClientRect().right) : 0,
            railSplit: split === undefined ? 0 : Math.floor(split - 4),
          };
        }.toString() +
        ")()",
    );
    const positions = [],
      frames = [];
    let y = 0;
    for (;;) {
      const [pos, max] = await ev(
        "window.layoutScroller ? (window.layoutScroller.scrollTop=" +
          y +
          ",[window.layoutScroller.scrollTop,window.layoutScroller.scrollHeight-window.layoutScroller.clientHeight]) : [0,0]",
      );
      if (positions.length && pos <= positions.at(-1)) {
        assert.ok(pos >= max - 1, "scroll made no progress: " + key);
        break;
      }
      positions.push(pos);
      await settle();
      frames.push((await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false })).data);
      if (pos >= max - 1) break;
      y = Math.min(max, pos + Math.max(1, info.bottom - info.top - 8));
    }
    const data =
      frames.length === 1
        ? frames[0]
        : await ev(
            "(" +
              stitch.toString() +
              ")(" +
              JSON.stringify(frames) +
              "," +
              JSON.stringify({ ...info, positions }) +
              ")",
          );
    await ev(`(() => {
      const panel = window.layoutScroller, saved = window.layoutCaptureStyle;
      if (panel && saved) [panel.style.boxShadow, panel.style.scrollbarWidth] = saved;
      window.layoutCaptureStyle = null;
    })()`);
    await writeFile(join(out, key + ".png"), Buffer.from(data, "base64"));
    record(positions);
  }
  if (!flag || flag === "--controls") {
    await load();
    const saveViewport = async (key) => {
      const shot = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
      await writeFile(join(out, key + ".png"), Buffer.from(shot.data, "base64"));
    };
    await checkControls({
      fixture,
      navigate,
      ev,
      send,
      settle,
      until,
      click,
      capture,
      setCaptureMedia,
      saveViewport,
    });
    await setCaptureMedia();
  }
  for (const dims of ["--extra-only", "--review", "--controls"].includes(flag)
    ? []
    : new Set([size, "400x560"])) {
    const [width, height] = dims.split("x").map(Number);
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await load();
    for (const lang of before ? ["ko"] : ["ko", "en", "zh", "ja"]) {
      await fixture("rich", lang);
      for (const tab of before
        ? ["provider:codex"]
        : ["home", "provider:claude", "provider:codex", "provider:agy", "alerts", "settings"]) {
        await navigate(tab);
        if (tab === "settings") {
          const alertSwitch = await ev("document.getElementById('limit-alerts')?.getAttribute('aria-checked')");
          assert.equal(alertSwitch, "false", "limit alerts default to off in " + lang);
          const selector = 'select:has(option[value="1800"])';
          const value = await ev(`document.querySelector('${selector}').value`);
          assert.equal(value, "1800", "capture the recommended interval");
          await ev(
            `document.querySelector('${selector}').closest('.setting-row').scrollIntoView({block:'center'})`,
          );
          await settle();
          const shot = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
          await writeFile(join(out, [dims, lang, "interval.png"].join("-")), Buffer.from(shot.data, "base64"));
        }
        const provider = tab.split(":")[1];
        await capture(
          [dims, lang, provider ?? tab].join("-"),
          provider
            ? [
                "#cli-home-" + provider,
                "#taskbar-window-" + provider,
                before ? "[role=radiogroup] [role=radio]" : "[data-account-action=switch]",
              ]
            : [],
        );
      }
      if (!before) {
        for (const action of ["remove", "disable"]) {
          await navigate(action === "remove" ? "provider:codex" : "settings");
          await click(action === "remove" ? "[data-account-action=remove]" : "#account-saving");
          await until(
            () => ev('document.querySelector("dialog[open] button:last-child") === document.activeElement'),
            "destructive dialog cancel focus",
          );
          await sleep(190);
          await capture([dims, lang, action].join("-"), ["dialog[open] button + button"]);
          await click("dialog button:last-child");
        }
      }
    }
  }
  // Additional conditional views and action states use the same production components.
  if (flag === "--review") {
    const [width, height] = size.split("x").map(Number);
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await load();
    await fixture("auto-long", "ko");
    await navigate("provider:codex");
    await capture("automatic-limit-ko", ["#taskbar-window-codex", "#cli-home-codex"]);
    await fixture("off", "en");
    await navigate("provider:codex");
    await capture("plan-en");
    for (const language of ["en", "ja"]) {
      await fixture("rich", language);
      await navigate("provider:codex");
      await click("[data-account-action=switch]");
      await capture("compare-" + language, ["dialog[open] [data-account-comparison]"]);
      await click("dialog button:last-child");
      await navigate("home");
    }
    await fixture("unknown", "en");
    await navigate("provider:codex");
    await capture("disconnected-en", ["#cli-home-codex"]);
    const showsMissingPath = await ev(
      "document.querySelector('[role=tabpanel]').innerText.includes('shared-testing-profile') && !document.querySelector('[role=tabpanel]').innerText.includes('someone-with-a-long-name')",
    );
    if (!showsMissingPath)
      results.at(-1).failures.push({ kind: "missingPinnedPath", element: "cli-home-codex" });
    await load("error");
    await until(() => ev('!!document.querySelector("main > [role=alert]")'), "startup error");
    await capture("startup-long-path", ["main > [role=alert]"]);
  } else if (!before && flag !== "--controls") {
    const [width, height] = size.split("x").map(Number);
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await load();
    for (const [state, tabs] of [
      ["errors", ["home", "provider:claude", "provider:codex", "provider:agy", "alerts", "settings"]],
      ["off", ["provider:codex", "settings"]],
      ["fallback", ["settings"]],
      ["readout-off", ["provider:codex"]],
      ["loading", ["provider:claude", "home"]],
      ["empty", ["home", "alerts"]],
      ["restore", ["provider:agy"]],
      ["clean", ["alerts"]],
      ["unknown", ["settings", "provider:codex"]],
      ["only-recovery", ["alerts"]],
      ["quiet", ["alerts"]],
    ]) {
      await fixture(state, "en");
      for (const tab of tabs) {
        await navigate(tab);
        if (state === "fallback")
          assert.ok(await ev('!!document.querySelector("#overlay-monitor")'), "fallback overlay settings");
        if (state === "readout-off")
          assert.ok(
            await ev('document.querySelector("#taskbar-window-codex")?.disabled'),
            "disabled native quota display",
          );
        await capture(state + "-" + tab.replace("provider:", ""));
      }
    }
    // Conditional command states and dialogs are exercised only against this synthetic IPC adapter.
    await extraViews({ fixture, navigate, click, capture, ev, settle, load, until });
  }
  if (!before && !flag) {
    await send("Emulation.setDeviceMetricsOverride", {
      width: 400,
      height: 500,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await load();
    for (const theme of ["light", "dark", "forced"]) {
      await setCaptureMedia([
        { name: "prefers-color-scheme", value: theme === "dark" ? "dark" : "light" },
        { name: "forced-colors", value: theme === "forced" ? "active" : "none" },
      ]);
      for (const lang of theme === "forced" ? ["ko"] : ["ko", "en", "zh", "ja"]) {
        await fixture("typical", lang);
        for (const tab of ["home", "provider:claude", "settings", "alerts", "dialog"]) {
          await navigate(tab === "dialog" ? "provider:claude" : tab);
          if (tab === "dialog") {
            await click("[data-account-action=remove]");
            assert.ok(
              await ev("document.activeElement === document.querySelector('dialog button:last-child')"),
            );
          }
          const required =
            tab === "home"
              ? [".service-strip .bar-fill", ".rail-refresh"]
              : tab === "provider:claude"
                ? [".hero-card .icon-btn", ".quota-card[role=meter]", ".adv-details"]
                : [];
          if (tab === "home") {
            // One bar per service: its most used live window.
            const percentages =
              await ev(`Array.from(document.querySelectorAll('.service-strip .bar-fill'), fill =>
              Math.round(100 * fill.getBoundingClientRect().width / fill.parentElement.getBoundingClientRect().width))`);
            assert.deepEqual(percentages, [29, 74, 18], theme + "/" + lang + " rendered remaining bars");
          }
          // The removed readout legend, markers, pace ticks, footer and text refresh buttons stay gone.
          assert.ok(
            await ev(`!document.querySelector('.readout-chip, .readout-marker, .pace-mark, footer')`),
            theme + "/" + lang + "/" + tab + " has no readout clutter",
          );
          await capture(["typical", theme, lang, tab.replace("provider:", "")].join("-"), required);
          if (tab === "dialog") await click("dialog button:last-child");
        }
      }
    }
    await ev('window.fixture.navigate({name:"settings"})');
    await until(
      () => ev('document.querySelector("[data-tab=settings]").ariaSelected === "true"'),
      "native navigation",
    );
    const press = async (key, modifiers = 0) => {
      await send("Input.dispatchKeyEvent", { type: "rawKeyDown", key, modifiers });
      await send("Input.dispatchKeyEvent", { type: "keyUp", key, modifiers });
      await settle();
    };
    await press("1", 2);
    assert.ok(await ev('document.querySelector("[data-tab=home]").ariaSelected === "true"'));
    await navigate("provider:claude");
    await ev(
      'document.querySelector(".copyable").dispatchEvent(new MouseEvent("contextmenu", {bubbles:true, cancelable:true}))',
    );
    const copiedText = await ev('document.querySelector(".copyable").textContent.trim()');
    await click("[popover] button");
    assert.ok(copiedText && (await ev("window.fixture.copied()")) === copiedText);
    const beforeRefresh = await ev("window.fixture.refreshCount()");
    await press("F5");
    await press("r", 2);
    assert.equal(await ev("window.fixture.refreshCount()"), beforeRefresh + 2);
    await press(",", 2);
    assert.ok(await ev('document.querySelector("[data-tab=settings]").ariaSelected === "true"'));
    await click("#reset-alerts");
    assert.equal(await ev('document.querySelector("#reset-alerts").ariaChecked'), "true");
    // Segmented radio groups: pick an option and read the checked one back.
    const selectValue = async (id, value) => {
      await click("#" + id + ' [data-value="' + value + '"]');
      assert.equal(
        await ev('document.querySelector("#' + id + ' [aria-checked=true]")?.dataset.value'),
        value,
        id + " selection",
      );
    };
    await selectValue("overlay-opacity", "70");
    const resets = await ev("window.fixture.positionResets()");
    await click("#reset-overlay-position");
    await click("#undo-position");
    assert.equal(await ev("window.fixture.positionResets()"), resets);
    await click("#reset-overlay-position");
    await until(() => ev("window.fixture.positionResets() > " + resets), "reset after the undo interval");
    assert.equal(await ev("window.fixture.positionResets()"), resets + 1);
    await click("#reset-overlay-position");
    await ev("window.fixture.next('wait-success')");
    await click("#quit-app");
    assert.deepEqual(await ev("window.fixture.resetsAtQuit()"), []);
    await ev("window.fixture.finish()");
    await until(() => ev("window.fixture.resetsAtQuit().length === 1"), "quit after pending position reset");
    assert.deepEqual(await ev("window.fixture.resetsAtQuit()"), [resets + 2]);
    await selectValue("readout-mode", "off");
    assert.equal(await ev('document.getElementById("overlay-opacity")'), null);
    await selectValue("theme", "dark");
    assert.equal(await ev("document.documentElement.dataset.theme"), "dark");
    await selectValue("display-metric", "used");
    await navigate("home");
    assert.equal(
      await ev('Math.round(parseFloat(document.querySelector(".service-strip .bar-fill").style.width))'),
      71,
    );
    await navigate("provider:claude");
    await click("[data-account-action=remove]");
    await press("F5");
    await press("1", 2);
    assert.equal(await ev("window.fixture.refreshCount()"), beforeRefresh + 2);
    assert.ok(await ev('!!document.querySelector("dialog[open]")'));
    await click("dialog button:last-child");
  }
  if (!before) {
    await send("Emulation.setDeviceMetricsOverride", {
      width: 312,
      height: 560,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await load();
    await fixture("typical", "ko");
    assert.ok(
      await ev(`[...document.querySelectorAll('[role=tab][data-tab^="provider:"]')].filter(tab =>
      tab.getBoundingClientRect().width > 0 && tab.getBoundingClientRect().bottom <= window.innerHeight && getComputedStyle(tab).visibility === 'visible').length === 3`),
      "service rail tabs remain visible in a narrow flyout",
    );
    assert.ok(
      await ev("document.documentElement.scrollWidth <= window.innerWidth"),
      "narrow layout fits the window",
    );
  }
  if (!before && !flag) await checkSetup({ send, ev, settle, click, out, metricsOnly });
  assert.deepEqual(browserErrors, [], "browser errors and failed HTTP responses");
  const failures = results.flatMap((r) => r.failures);
  console.log(results.length + " views; " + failures.length + " layout failures");
  if (failures.length) process.exitCode = 1;
} finally {
  await writeFile(join(out, "measurements.json"), JSON.stringify(results, null, 2));
  if (send && ws.readyState === WebSocket.OPEN)
    await Promise.race([send("Browser.close").catch(() => {}), sleep(1500)]);
  ws?.close();
  if (edge.exitCode === null) {
    await Promise.race([once(edge, "exit"), sleep(3000)]);
    if (edge.exitCode === null) edge.kill();
  }
  server.close();
  await rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 250 });
}

async function extraViews({ fixture, navigate, click, capture, ev, settle, load, until }) {
  const next = async (v) => ev("window.fixture.next(" + JSON.stringify(v) + ")");
  const finish = async () => {
    await ev("window.fixture.finish()");
    await settle();
  };
  const tab = "provider:codex";
  await fixture("rich", "en");
  await navigate(tab);
  await assert.rejects(
    () => ev("window.__TAURI_INTERNALS__.invoke('unknown_fixture_command')"),
    /Unsupported fixture IPC/,
  );
  const savedAccounts = () =>
    ev(`window.__TAURI_INTERNALS__.invoke('get_status', {}).then(s => s.providers.flatMap(p =>
    p.accounts.map(a => ({ provider: p.provider, id: a.id, current: a.current, readable: a.storageState === 'ok',
      checkedAt: a.checkedAt, limits: a.windows.map(w => [w.id, w.utilization]) }))))`);
  const beforeSaved = await savedAccounts();
  await click('[data-account-action="check-saved"]');
  await until(
    async () =>
      (await savedAccounts()).some((a) => a.provider === "codex" && a.limits[0]?.[0] === "fixture-saved-limit"),
    "inactive saved limit update",
  );
  for (const after of await savedAccounts()) {
    const old = beforeSaved.find((a) => a.provider === after.provider && a.id === after.id);
    if (after.provider === "codex" && !after.current && after.readable) {
      assert.ok(Date.parse(after.checkedAt) > Date.parse(old.checkedAt));
      assert.notDeepEqual(after.limits, old.limits);
    } else assert.deepEqual(after, old);
  }
  await click("[data-account-action=alias]");
  const changeAlias = async (value) => {
    await ev(`(v => {
      const el = document.querySelector('form input');
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, v);
      el.dispatchEvent(new Event('input', { bubbles: true }));
    })(${JSON.stringify(value)})`);
    await settle();
  };
  const submitAlias = "form button[type=submit]";
  await changeAlias("가".repeat(65));
  assert.equal(await ev("document.querySelector('form input').getAttribute('aria-invalid')"), "true");
  assert.ok(await ev("document.querySelector('form button[type=submit]').disabled"));
  const alias = "😀".repeat(64);
  await changeAlias(alias);
  await next("failure");
  await click(submitAlias);
  await until(() => ev("!!document.querySelector('form [role=alert]')"), "alias save failure");
  assert.equal(await ev("document.querySelector('form input').value"), alias);
  assert.ok(await ev("document.querySelector('form [role=alert]').textContent.includes('failed')"));
  assert.ok(
    await ev("document.activeElement === document.querySelector('form input')"),
    "refocus the editor after a failed save",
  );
  await click(submitAlias);
  await until(() => ev("!document.querySelector('form input')"), "successful nickname save");
  assert.ok(
    await ev("document.activeElement === document.querySelector('[data-account-action=alias]')"),
    "return focus after saving",
  );
  await click("[data-account-action=alias]");
  await changeAlias("");
  await click(submitAlias);
  await until(() => ev("!document.querySelector('form input')"), "empty nickname accepted");
  assert.deepEqual(
    await ev("window.__TAURI_INTERNALS__.invoke('get_status', {}).then(s => s.settings.accountAliases)"),
    {},
  );
  await fixture("onboarding", "en");
  await capture("onboarding", ["[data-onboarding] #onboard-interval"]);
  const refreshes = await ev("window.fixture.refreshCount()");
  await click("[data-onboarding] #allowAgyCli");
  assert.equal(await ev("window.fixture.refreshCount()"), refreshes);
  const unselected = await ev(
    `[...document.querySelectorAll('[data-onboarding] [data-service][aria-checked=false]')].map(row => row.dataset.service)`,
  );
  await click("[data-onboarding] [data-variant=accent]");
  await until(() => ev('!!document.querySelector("[role=tabpanel]")'), "onboarding completed");
  assert.deepEqual(
    await ev("window.__TAURI_INTERNALS__.invoke('get_status', {}).then(s => s.settings.hiddenProviders)"),
    unselected,
    "onboarding hides unselected services",
  );
  for (const [state, provider] of [
    ["rich", tab],
    ["restore", "provider:agy"],
  ]) {
    await fixture(state, "en");
    await navigate(provider);
    await click("[data-account-action=switch]");
    await until(() => ev('!!document.querySelector("dialog[open]")'), "review dialog");
    await sleep(220);
    await capture(state + "-review", ["dialog[open] [data-account-comparison]"]);
    await next("wait-failure");
    await click("dialog button");
    await capture(state + "-pending", ["dialog[aria-busy=true]"]);
    await finish();
    await capture(state + "-failed", ["dialog [role=alert]"]);
    await click("dialog button");
    await until(() => ev('!document.querySelector("dialog")'), "completed switch");
    await capture(state + "-complete", ["p[role=status]"]);
  }
  await fixture("off", "en");
  await navigate(tab);
  await next("wait-failure");
  await click("[data-account-action=enable-saving]");
  await capture("enable-saving-pending", ["button:disabled svg[role=img]"]);
  await finish();
  await navigate("settings");
  const change = async (selector, value) => {
    await ev(
      "((s)=>{s.value=" +
        JSON.stringify(value) +
        ';s.dispatchEvent(new Event("change",{bubbles:true}))})(document.querySelector(' +
        JSON.stringify(selector) +
        "))",
    );
    await settle();
  };
  await next("failure");
  await change("#settings-language", "ja");
  await next("failure");
  await change("#settings-interval", "300");
  await next("failure");
  await click('#readout-mode [data-value="off"]');
  for (const id of ["settings-autostart", "allow-agy-cli", "account-saving", "reset-alerts"]) {
    await next("failure");
    await click("#" + id);
  }
  await click("#limit-alerts");
  await next("failure");
  await click("#test-notification");
  await capture("settings-failed", ['.setting-row:has(#test-notification) button[aria-label="Dismiss error"]']);
  await next("wait-success");
  await click("#test-notification");
  await capture("settings-saving", [".setting-row button:disabled"]);
  await finish();
  await capture("settings-sent");
  await next("wait-success");
  await click("#copy-diagnostics");
  await capture("diagnostics-busy", ["#copy-diagnostics:disabled"]);
  await finish();
  await click("details:has(pre) summary");
  await capture("diagnostics-open", ["details[open] pre"]);
  await next("failure");
  await click("#copy-diagnostics");
  await capture("diagnostics-failed");
  await fixture("errors", "en");
  await navigate("alerts");
  await next("wait-success");
  await click('[data-issue-id="state:codex:recovery"] button');
  await capture("alerts-action-busy", ["[data-issue-id] button:disabled"]);
  await finish();
  await click('[data-issue-id="notice:9"] button[aria-label]');
  assert.equal(await ev("document.querySelector('[data-issue-id=\"notice:9\"]')"), null);
  assert.ok(
    await ev("window.__TAURI_INTERNALS__.invoke('get_status').then(s => s.notices.every(n => n.id !== 9))"),
  );
  await click(".sticky button");
  await capture("notice-restored", ['[data-issue-id^="restored:"]']);
  assert.ok(
    await ev(
      "document.querySelector('[data-issue-id^=\"restored:\"]').textContent.includes('Completed a synthetic refresh.')",
    ),
  );
  await ev("window.fixture.disconnected()");
  await settle();
  await capture("reconnect", ["main > [role=alert]"]);
  await load("loading");
  await capture("startup-loading", ["main > [role=status]"]);
  await load("error");
  await until(() => ev('!!document.querySelector("main > [role=alert]")'), "startup error");
  await capture("startup-error", ["main > [role=alert]"]);
}
