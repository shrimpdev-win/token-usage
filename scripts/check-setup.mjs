import assert from "node:assert/strict";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";

// Exercise the embedded document with synthetic settings, never the installer IPC.
export async function checkSetup({ send, ev, settle, click, out, metricsOnly }) {
  const results = [];
  await send("Page.navigate", { url: "about:blank" });
  await settle();
  const version = JSON.parse(await readFile("package.json", "utf8")).version;
  const read = async (name) => readFile("installer/src/wizard." + name, "utf8");
  const css = await read("css"),
    js = await read("js");
  const html = (await read("html"))
    .replace("__CSS__", () => css)
    .replace("__ICON__", (await readFile("src-tauri/icons/128x128.png")).toString("base64"))
    .replace("__JS__", () => js);
  const frameId = (await send("Page.getFrameTree")).frameTree.frame.id;
  for (const lang of ["ko", "en", "ja", "zh"])
    for (const theme of ["light", "dark"])
      for (const installedVersion of [null, "0.3.0", version, "99.0.0"]) {
        const cfg = {
          lang,
          theme,
          version,
          newerInstalled: installedVersion === "99.0.0",
          installedVersion,
          path: "C:\\Users\\Alex\\AppData\\Local\\Token Usage",
          desktopShortcut: false,
          autostart: !!installedVersion,
        };
        const content = html.replace(
          "const boot=__BOOT__;",
          "window.calls=[];window.ipc={postMessage:s=>calls.push(JSON.parse(s))};var boot=" +
            JSON.stringify(cfg) +
            ";",
        );
        await send("Emulation.setDeviceMetricsOverride", {
          width: 424,
          height: 518,
          deviceScaleFactor: installedVersion ? 1.5 : 2,
          mobile: false,
        });
        await send("Page.setDocumentContent", { frameId, html: content });
        await settle();
        await ev('document.querySelector("img").decode()');
        const measure = async (stage) => {
          const v = await ev(
            '({w:document.body.scrollWidth,h:document.body.scrollHeight,over:[...document.querySelectorAll("button,p,section")].filter(e=>e.offsetHeight && (e.scrollHeight>e.clientHeight+1||e.scrollWidth>e.clientWidth+1)).map(e=>e.id),cta:document.querySelector("#btn-go").textContent})',
          );
          if (v.w > 425 || v.h > 519 || v.over.length || !v.cta)
            throw Error(JSON.stringify({ lang, theme, stage, ...v }));
          results.push({ lang, theme, stage, ...v });
        };
        const shot = async (name) =>
          writeFile(
            join(out, name + ".png"),
            Buffer.from((await send("Page.captureScreenshot")).data, "base64"),
          );
        await measure("start");
        if (cfg.newerInstalled) {
          await click("#btn-go");
          assert(await ev("calls.some(c=>c.action==='close') && !calls.some(c=>c.action==='install')"));
          continue;
        }
        if (!metricsOnly && lang === "ko") await shot("setup-" + theme + "-" + (installedVersion || "new"));
        await click("#license");
        assert(await ev('document.querySelector("dialog").open'));
        await click("#back");
        await click("#o-desk");
        await click("#btn-go");
        assert.deepEqual(await ev("calls.find(c=>c.action==='install')"), {
          action: "install",
          autostart: !!installedVersion,
          desktopShortcut: true,
        });
        for (const s of [
          "verify",
          "installing",
          "options",
          "optionsError",
          "failed",
          "integrity",
          "cancelled",
          "done",
          "launchError",
        ]) {
          await ev('setupUpdate("' + s + '",0)');
          await measure(s);
          if (s === "optionsError") {
            await click("#btn-go");
            assert(await ev("calls.some(c=>c.action==='retryOptions')"));
          }
          if (!metricsOnly && s === "done" && lang === "ko" && !installedVersion)
            await shot("setup-" + theme + "-done");
        }
        await click("#btn-go");
        assert(await ev("calls.some(c=>c.action==='launch')"));
      }

  console.log(results.length, "setup states passed");
}
