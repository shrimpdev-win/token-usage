<p align="center"><img src="src-tauri/icons/128x128.png" width="88" alt="Token Usage"></p>
<h1 align="center">Token Usage</h1>
<p align="center">A lightweight Windows taskbar &amp; overlay monitor for <strong>Claude Code</strong>, <strong>Codex</strong>, and <strong>Antigravity</strong> plan limits — with encrypted local account switching.</p>

<p align="center">
  <a href="https://shrimpdev.win/en/programs/token-usage/"><img alt="Download on shrimpdev.win" src="https://img.shields.io/badge/Download-shrimpdev.win-0f6cbd"></a>
  <a href="https://github.com/shrimpdev-win/token-usage/actions/workflows/ci.yml"><img alt="CI Checks" src="https://github.com/shrimpdev-win/token-usage/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="GPL-3.0-only" src="https://img.shields.io/badge/License-GPL--3.0-blue"></a>
  <a href="https://shrimpdev.win/en/programs/token-usage/"><img alt="Version v0.3.0" src="https://img.shields.io/badge/Version-v0.3.0-326d54"></a>
  <img alt="Tauri 2 · Rust · React 19" src="https://img.shields.io/badge/Stack-Tauri%202%20%C2%B7%20Rust%20%C2%B7%20React%2019-43556c">
  <img alt="Windows x64" src="https://img.shields.io/badge/Platform-Windows%20x64-0078d4">
  <img alt="EN · KO · ZH · JA" src="https://img.shields.io/badge/Languages-EN%20%C2%B7%20KO%20%C2%B7%20ZH%20%C2%B7%20JA-654e88">
</p>

<p align="center">
  <strong><a href="https://shrimpdev.win/en/programs/token-usage/">Official Website &amp; Windows Download (shrimpdev.win)</a></strong> · <a href="https://shrimpdev.win/ko/programs/token-usage/">한국어 다운로드 페이지</a>
</p>

**English** | [한국어](README.ko.md)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/home-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/home-light.png">
  <img src="docs/screenshots/home-light.png" alt="Token Usage v0.3.0 Command Capsule widget and Command Rail overview window showing Claude Code, Codex, and Antigravity remaining limits" width="100%">
</picture>

## Why Token Usage?

Check remaining 5-hour and weekly quotas for **Claude Code**, **Codex CLI**, and **Antigravity CLI (`agy`)** right from your Windows taskbar or a compact floating capsule — without opening terminals or breaking focus. Token Usage runs locally with zero telemetry, lets you choose only the services you use, and optionally seals signed-in accounts with Windows DPAPI so you can compare quotas across accounts and switch in one click.

## Key features

| Feature | How it works |
| --- | --- |
| **Command Capsule readout** | Shows per-service icons, crisp percentages, and slim brand/status progress bars in the Windows taskbar or an on-screen floating overlay (auto-falls back to overlay when taskbar space is tight). Hovering displays a clean percentage-only tooltip; right-click to refresh or switch display mode. |
| **Command Rail flyout** | Fixed left icon rail with live status dots, compact topbar (`Left %` / `Used %` toggle, always-on-top pin, close), and one-click refresh. |
| **Themes & service picker** | Choose **System**, **Dark**, or **Light** theme and toggle only the services you use during first-run onboarding or at the top of Settings. |
| **Encrypted account switching** | Opt-in local account vault sealed with **Windows DPAPI** (current-user scope). Check remaining limits across all saved accounts at once, assign custom aliases, and switch safely with transactional rollback protection. |
| **Flexible alerts & intervals** | Optional Windows notifications at custom warning/critical thresholds (20% / 5% by default) plus recovery alerts when low limits reset. Supports Manual, 1, 2, 5, 15, 30, and 60-minute refresh intervals and a configurable global shortcut. |
| **Multilingual UI** | Built-in **English**, **한국어**, **简体中文**, and **日本語** interface and installer. |

| Service details & account switching | Instant settings |
| :---: | :---: |
| <img src="docs/screenshots/detail-dark.png" width="380" alt="Claude Code detail view with 5-hour and weekly quotas and encrypted saved accounts"> | <img src="docs/screenshots/settings-dark.png" width="380" alt="Settings view showing visible-service toggles, quota metric, theme, and display mode"> |

## Download and install

Download the official Windows x64 installer from the official website:

- **English**: [**Download Token Usage on shrimpdev.win**](https://shrimpdev.win/en/programs/token-usage/)
- **한국어**: [**개발새우(shrimpdev.win)에서 내려받기**](https://shrimpdev.win/ko/programs/token-usage/)
- **简体中文**: [在 shrimpdev.win 下载](https://shrimpdev.win/zh/programs/token-usage/) · **日本語**: [shrimpdev.win でダウンロード](https://shrimpdev.win/ja/programs/token-usage/)

Run `Token Usage_0.3.0_x64-setup.exe` (per-user install, no administrator elevation required). Make sure you are already signed in to the CLI tools you use (`claude` `/login`, Codex CLI, or `agy`), pick your services on first launch, and click the capsule or tray icon to open the window.

### Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `F5` / `Ctrl+R` | Refresh all enabled services |
| `Ctrl+1…9` | Jump to a tab along the left rail |
| `Ctrl+,` | Open Settings |
| Custom global hotkey | Toggle the Token Usage window from any app (configured in Settings) |

## Notice — unofficial APIs

Token Usage queries internal quota/profile endpoints using your existing local CLI login tokens. These endpoints are not officially documented public APIs: upstream providers may change them without notice, and third-party use of subscription tokens may be restricted by provider terms of service. Review each service's terms before using this app and use it at your own discretion.

## Privacy and local data

- **Direct requests only (no analytics, no proxy servers):**
  - **Claude Code**: `api.anthropic.com/api/oauth/usage` and `…/oauth/profile`
  - **Codex**: `chatgpt.com/backend-api/wham/usage`
  - **Antigravity (`agy`)**: Google Cloud Code (`loadCodeAssist`, `retrieveUserQuotaSummary`), `googleapis.com/oauth2/v3/userinfo`, and local `agy.exe` version/fallback lookup when enabled
- **Tokens stay in Rust**: OAuth tokens are never passed to WebView, logs, notifications, or diagnostics. Diagnostics mask emails and user profile paths.
- **Account saving is off by default**: When enabled, saved logins are encrypted with Windows DPAPI under `%LOCALAPPDATA%\kr.argos.tokenusage\accounts\`. Disabling it removes saved entries.
- **Uninstall cleanup**: Settings live in `%APPDATA%\kr.argos.tokenusage` and local vault/WebView data in `%LOCALAPPDATA%\kr.argos.tokenusage`. The NSIS uninstaller cleans up startup entries and optionally removes stored app data.

## Build from source and verify

Requirements on Windows: Node.js (`>=22.13`, see `.nvmrc`), Rust MSVC toolchain (see `rust-toolchain.toml`), Visual Studio Build Tools (**Desktop development with C++**), and WebView2 Runtime.

```powershell
npm ci
npm run dev            # Development mode
npm run build          # Release binary + NSIS installer (src-tauri/target/release/bundle/nsis/)
```

Run the full verification suite (uses synthetic fixtures only — no real credentials or network calls):

```powershell
npm run typecheck
npm run lint
npm run test:ui
npm run build:ui
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets --locked -- -D warnings
cargo test --locked --manifest-path src-tauri/Cargo.toml
cargo test --locked --manifest-path src-tauri/Cargo.toml --release
npm run test:desktop
```

The v0.3.0 verification suite covers **218 Vitest UI tests, 293 Rust unit/integration tests, and an isolated WebView2 desktop smoke test**.

## Documentation

| Topic | Document |
| --- | --- |
| Release history | [Changelog](CHANGELOG.md) |
| Contributing guide | [Contributing](CONTRIBUTING.md) |
| Security & vulnerability reporting | [Security policy](SECURITY.md) |
| Brand mark attribution | [Assets notice](src-tauri/assets/README.md) |

## License

Copyright © 2026 shrimpdev. Token Usage is licensed under the GNU General Public License v3.0 (`GPL-3.0-only`). See [LICENSE](LICENSE).
