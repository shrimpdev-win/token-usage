(() => {
  const labels = {
    ko: {
      newer: "이미 더 높은 버전이 설치되어 있습니다.",
      intro: "Claude Code, Codex, Antigravity의 남은 한도를\n작업표시줄에서 확인하세요.",
      upgrade: "기존 계정과 설정을 유지합니다.",
      auto: "Windows 로그인 시 자동 시작",
      desktop: "바탕 화면에 바로가기 만들기",
      install: "설치하기",
      update: "업데이트",
      reinstall: "다시 설치",
      close: "닫기",
      verify: "설치 파일을 확인하고 있습니다.",
      installing: "Token Usage를 설치하고 있습니다.",
      options: "선택한 설정을 적용하고 있습니다.",
      busy: "설치 중…",
      done: "설치가 완료되었습니다.",
      hint: "시계 옆 알림 영역에서 열 수 있습니다.",
      launch: "Token Usage 열기",
      launchError: "시작 메뉴에서 Token Usage를 열어 주세요.",
      failed: "설치하지 못했습니다. 앱을 닫고 다시 시도하세요.",
      integrity: "설치 파일을 다시 다운로드해 주세요.",
      optionsError: "설치가 끝났지만 선택한 설정을 적용하지 못했습니다.",
      retry: "다시 시도",
      cancelled: "설치를 취소했습니다.",
      legal: "현재 Windows 계정에 설치됩니다. 이 프로그램은 GNU GPL 3.0에 따라 배포됩니다.",
    },
    en: {
      newer: "A newer version is already installed.",
      intro: "Track your Claude Code, Codex and Antigravity\nlimits right on your taskbar.",
      upgrade: "Your accounts and settings will be kept.",
      auto: "Start when I sign in to Windows",
      desktop: "Create a desktop shortcut",
      install: "Install",
      update: "Update",
      reinstall: "Reinstall",
      close: "Close",
      verify: "Checking the installer…",
      installing: "Installing Token Usage…",
      options: "Applying your preferences…",
      busy: "Installing…",
      done: "Installation complete",
      hint: "Look for the icon next to the clock.",
      launch: "Open Token Usage",
      launchError: "Open Token Usage from the Start menu.",
      failed: "Close Token Usage and try again.",
      integrity: "Download a new copy of the installer.",
      optionsError: "Installed, but preferences could not be applied.",
      retry: "Try again",
      cancelled: "Installation cancelled",
      legal: "Installs for this Windows account. This program is distributed under the GNU GPL 3.0 license.",
    },
    ja: {
      newer: "より新しいバージョンがすでにインストールされています。",
      intro: "Claude Code、Codex、Antigravity の残り枠を\nタスクバーで確認できます。",
      upgrade: "アカウントと設定は保持されます。",
      auto: "Windows ログイン時に起動",
      desktop: "デスクトップにショートカットを作成",
      install: "インストール",
      update: "更新",
      reinstall: "再インストール",
      close: "閉じる",
      verify: "ファイルを確認しています。",
      installing: "Token Usage をインストールしています。",
      options: "設定を適用しています。",
      busy: "インストール中…",
      done: "インストールが完了しました。",
      hint: "時計の横の通知領域から開けます。",
      launch: "Token Usage を開く",
      launchError: "スタートメニューから開いてください。",
      failed: "アプリを閉じて、もう一度お試しください。",
      integrity: "インストーラーを再ダウンロードしてください。",
      optionsError: "インストール後の設定に失敗しました。",
      retry: "再試行",
      cancelled: "インストールがキャンセルされました。",
      legal: "現在の Windows アカウントにインストールします。GNU GPL 3.0 に基づいて配布されています。",
    },
    zh: {
      newer: "已安装更高版本。",
      intro: "在任务栏查看 Claude Code、Codex 和\nAntigravity 的剩余额度。",
      upgrade: "将保留现有账户和设置。",
      auto: "登录 Windows 时自动启动",
      desktop: "创建桌面快捷方式",
      install: "安装",
      update: "更新",
      reinstall: "重新安装",
      close: "关闭",
      verify: "正在验证安装文件…",
      installing: "正在安装 Token Usage…",
      options: "正在应用设置…",
      busy: "正在安装…",
      done: "安装完成",
      hint: "可从时钟旁的通知区域打开。",
      launch: "打开 Token Usage",
      launchError: "请从开始菜单打开 Token Usage。",
      failed: "请关闭应用后重试。",
      integrity: "请重新下载安装程序。",
      optionsError: "安装完成，但无法应用设置。",
      retry: "重试",
      cancelled: "安装已取消",
      legal: "仅为当前 Windows 账户安装。本程序根据 GNU GPL 3.0 许可证发布。",
    },
  };
  const $ = (id) => document.getElementById(id);
  const d = labels[boot.lang] || labels.en;
  document.documentElement.lang = boot.lang;
  document.documentElement.classList.toggle("dark", boot.theme === "dark");
  const send = (action, fields = {}) => window.ipc.postMessage(JSON.stringify({ action, ...fields }));
  const close = $("close"),
    go = $("btn-go"),
    path = $("path"),
    progress = $("progress");
  const installed = boot.installedVersion;
  const same = installed === boot.version || installed === boot.version + ".0";
  $("version").textContent =
    installed && !same && !boot.newerInstalled ? "v" + installed + "  →  " + boot.version : "v" + boot.version;
  close.setAttribute("aria-label", d.close);
  path.title = path.textContent = boot.path;
  $("legal").textContent = d.legal;
  $("back").textContent = d.close;
  $("license").onclick = () => document.querySelector("dialog").showModal();
  const option = (id, text, initial) => {
    const el = $(id);
    el.querySelector("span").textContent = text;
    el.setAttribute("aria-pressed", String(initial));
    const on = () => el.getAttribute("aria-pressed") === "true";
    el.onclick = () => el.setAttribute("aria-pressed", String(!on()));
    return on;
  };
  const auto = option("o-auto", d.auto, boot.autostart);
  const desktop = option("o-desk", d.desktop, boot.desktopShortcut);
  let stage = "start";
  function render(next, code = 0) {
    stage = next;
    const busy = ["verify", "installing", "options"].includes(next);
    const ready = next === "start";
    const done = next === "done" || next === "launchError";
    const problem = next === "optionsError";
    const fatal = next === "integrity" || next === "missing" || next === "newer";
    const choices = ready || problem;
    close.disabled = busy;
    go.disabled = busy;
    $("s-start").hidden = !choices;
    progress.hidden = choices;
    progress.dataset.kind = busy ? "busy" : done ? "done" : "error";
    progress.querySelector(".meter").setAttribute("aria-label", d.busy);
    progress.querySelector(".meter").hidden = !busy;
    $("phase").textContent = busy ? d[next] : done ? d.hint : code ? "Windows · " + code : "";
    $("message").textContent = ready
      ? installed
        ? d.upgrade
        : d.intro
      : busy
        ? d.busy
        : fatal
          ? next === "newer"
            ? d.newer
            : d.integrity
          : d[next] || d.failed;
    go.textContent = busy
      ? d.busy
      : ready
        ? same
          ? d.reinstall
          : installed
            ? d.update
            : d.install
        : done
          ? d.launch
          : fatal
            ? d.close
            : d.retry;
    if (!busy && !ready) go.focus();
  }
  go.onclick = () => {
    if (go.disabled) return;
    if (stage === "done" || stage === "launchError") return send("launch");
    if (stage === "integrity" || stage === "missing" || stage === "newer") return send("close");
    const retry = stage === "optionsError";
    render(retry ? "options" : "verify");
    send(retry ? "retryOptions" : "install", { autostart: auto(), desktopShortcut: desktop() });
  };
  close.onclick = () => send("close");
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !close.disabled && !document.querySelector("dialog").open) send("close");
  });
  document.addEventListener("mousedown", (e) => {
    if (e.button === 0 && e.target.closest("#drag,#hero,h1") && !e.target.closest("button")) send("drag");
  });
  window.setupUpdate = render;
  window.recheckFit = () => send("fitSize", { cssWidth: innerWidth, cssHeight: innerHeight });
  window.addEventListener("resize", window.recheckFit);
  render(boot.newerInstalled ? "newer" : "start");
  requestAnimationFrame(window.recheckFit);
})();
