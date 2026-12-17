// Exercise the real browser popup. Assigning select.value cannot catch a clipped picker,
// a second chevron or a leaking Escape shortcut.
import assert from "node:assert/strict";

export async function checkControls({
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
}) {
  const resize = (width, height, deviceScaleFactor = 1) =>
    send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor, mobile: false });
  const key = async (key, windowsVirtualKeyCode) => {
    for (const type of ["rawKeyDown", "keyUp"])
      await send("Input.dispatchKeyEvent", {
        type,
        key,
        code: key,
        windowsVirtualKeyCode,
        nativeVirtualKeyCode: windowsVirtualKeyCode,
      });
    await settle();
  };
  const open = async (id) => {
    await ev(`document.getElementById("${id}").scrollIntoView({block:"center"})`);
    await settle();
    const center = await ev(`(() => {
      const rect=document.getElementById("${id}").getBoundingClientRect();
      return {x:rect.left+rect.width/2,y:rect.top+rect.height/2};
    })()`);
    for (const type of ["mousePressed", "mouseReleased"])
      await send("Input.dispatchMouseEvent", {
        type,
        ...center,
        button: "left",
        clickCount: 1,
      });
    await settle();
    await until(() => ev(`document.getElementById("${id}")?.matches(":open")`), id + " opens");
    const measurements = await ev(`((id)=>{
      const select = document.getElementById(id);
      const picker = getComputedStyle(select, "::picker(select)");
      const rect = select.selectedOptions[0].getBoundingClientRect();
      const hit = document.elementFromPoint(rect.x+rect.width/2,rect.y+rect.height/2);
      return {
        custom: picker.appearance === "base-select",
        indicator: getComputedStyle(select,"::picker-icon").display,
        visible: rect.top>=0 && rect.bottom<=innerHeight + 1 && rect.left>=0 && rect.right<=innerWidth + 1 && rect.height>0,
        reachable: hit===select || hit===select.selectedOptions[0],
      };
    })("${id}")`);
    assert.deepEqual(
      measurements,
      { custom: true, indicator: "none", visible: true, reachable: true },
      id + " selected option fits and is reachable",
    );
  };
  for (const theme of ["light", "dark"]) {
    await setCaptureMedia([{ name: "prefers-color-scheme", value: theme }]);
    await resize(400, 440, 1.5);
    await fixture("typical", "ko");
    await navigate("settings");
    for (const id of [
      "settings-language",
      "settings-interval",
      "warn-percent",
      "critical-percent",
      "overlay-monitor",
    ]) {
      await open(id);
      if (id === "settings-language") await saveViewport("select-" + theme);
      await key("Escape", 27);
      assert.equal(
        await ev('document.querySelector("[data-tab=settings]").ariaSelected'),
        "true",
        "Escape closes only the picker",
      );
      assert.ok(await ev(`!document.getElementById("${id}").matches(":open")`));
    }
    await open("settings-language");
    await key("ArrowUp", 38);
    await key("Enter", 13);
    await until(() => ev('document.documentElement.lang==="en"'), "keyboard changes language");
    await click("#undo-language");
    await until(() => ev('document.documentElement.lang==="ko"'), "undo language");
    await fixture("accounts", "ko");
    await navigate("provider:agy");
    await capture("account-list-" + theme, [".account-row .account-current", ".account-row .switch-btn"]);
    assert.equal(await ev('document.querySelector(".account-list [role=listitem]").dataset.current'), "true");
    assert.ok(await ev('document.querySelector(".account-list").innerText.includes("다시 로그인 필요")'));
    assert.equal(
      await ev('document.querySelectorAll(".account-list .badge").length'),
      0,
      "redundant provider plans omitted",
    );
    await ev('document.querySelector(".section-head").scrollIntoView({block:"start"})');
    await settle();
    await saveViewport("accounts-" + theme);
    await fixture("reauth", "ko");
    await navigate("provider:claude");
    await capture("reauth-" + theme, [".lookup-notice button", ".quota-summary"]);
    assert.equal(await ev("document.querySelectorAll('.quota-summary').length"), 1);
    assert.equal(await ev("document.querySelectorAll('.quota-note').length"), 0);
    await saveViewport("reauth-" + theme);
  }
  for (const scenario of ["other-loading", "stuck"]) {
    await fixture(scenario, "ko");
    await navigate("provider:claude");
    const count = await ev("window.fixture.refreshCount()");
    await click(".hero-card .icon-btn");
    assert.equal(
      await ev("window.fixture.refreshCount()"),
      count + 1,
      scenario + " cannot block a targeted refresh",
    );
    await settle();
    await capture(scenario, [".hero-card"]);
  }
  // The release window is compact, but the renderer also needs to survive DPI and large desktop previews.
  for (const [width, height] of [
    [312, 420],
    [400, 440],
    [520, 640],
    [960, 640],
    [1280, 800],
    [1600, 920],
  ]) {
    await resize(width, height);
    for (const theme of ["light", "dark"]) {
      await setCaptureMedia([{ name: "prefers-color-scheme", value: theme }]);
      for (const [state, tab] of [
        ["typical", "settings"],
        ["empty", "home"],
        ["loading", "home"],
        ["errors", "home"],
        ["accounts", "provider:agy"],
        ["reauth", "provider:claude"],
      ]) {
        await fixture(state, "ko");
        await navigate(tab);
        await capture([width, theme, state, tab.replace("provider:", "")].join("-"));
      }
    }
  }
}
