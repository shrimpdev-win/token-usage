<p align="center"><img src="src-tauri/icons/128x128.png" width="88" alt="Token Usage"></p>
<h1 align="center">Token Usage</h1>
<p align="center">A lightweight Windows taskbar &amp; overlay monitor for <strong>Claude Code</strong>, <strong>Codex</strong>, and <strong>Antigravity</strong> plan limits — with encrypted local account switching.</p>

<p align="center">
  <a href="https://shrimpdev.win/en/programs/token-usage/"><img alt="Download on shrimpdev.win" src="https://img.shields.io/badge/Download-shrimpdev.win-0f6cbd"></a>
  <a href="https://github.com/shrimpdev-win/token-usage/actions/workflows/ci.yml"><img alt="CI Checks" src="https://github.com/shrimpdev-win/token-usage/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="GPL-3.0-only" src="https://img.shields.io/badge/License-GPL--3.0-blue"></a>
  <a href="https://shrimpdev.win/en/programs/token-usage/"><img alt="Version v0.4.2" src="https://img.shields.io/badge/Version-v0.4.2-326d54"></a>
  <img alt="Tauri 2 · Rust · React 19" src="https://img.shields.io/badge/Stack-Tauri%202%20%C2%B7%20Rust%20%C2%B7%20React%2019-43556c">
  <img alt="Windows x64" src="https://img.shields.io/badge/Platform-Windows%20x64-0078d4">
  <img alt="EN · KO · ZH · JA" src="https://img.shields.io/badge/Languages-EN%20%C2%B7%20KO%20%C2%B7%20ZH%20%C2%B7%20JA-654e88">
</p>

<p align="center">
  <strong><a href="https://shrimpdev.win/en/programs/token-usage/">Official Website &amp; Windows Download (shrimpdev.win)</a></strong> · <a href="https://shrimpdev.win/ko/programs/token-usage/">한국어 다운로드 페이지</a>
</p>

**English** | [한국어](README.ko.md)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/0.4/home-en-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/0.4/home-en-light.png">
  <img src="docs/screenshots/0.4/home-en-light.png" alt="Token Usage widget, overview of three services and Claude Code limits" width="100%">
</picture>

## Why Token Usage?

Check **Claude Code**, **Codex** and **Antigravity** limits on your Windows taskbar. Click the widget to see when each limit resets and compare saved accounts. Saving sign-ins is optional. Windows DPAPI protects saved sign-ins for the current user.

## Key features

| Feature | How it works |
| --- | --- |
| **Taskbar and overlay** | The widget fits between app buttons and the notification area. It moves into an overlay when space is tight or button positions are uncertain. Right-click to refresh or change modes. |
| **Service details** | Select a service to see each quota, its reset time and when older values were checked. Switch between remaining and used percentages in the header. |
| **Themes & service picker** | Choose **System**, **Dark**, or **Light** theme and toggle only the services you use during first-run onboarding or at the top of Settings. |
| **Saved accounts** | The active account comes first. Check all saved limits together, see which account needs attention, click an account name to edit its alias, or compare quotas before switching. |
| **Flexible alerts & intervals** | Optional Windows notifications at custom warning/critical thresholds (20% / 5% by default) plus recovery alerts when low limits reset. Supports Manual, 1, 2, 5, 15, 30, and 60-minute refresh intervals and a configurable global shortcut. |
| **Multilingual UI** | Built-in **English**, **한국어**, **简体中文**, and **日本語** interface and installer. |

| Saved accounts | Language picker |
| :---: | :---: |
| <img src="docs/screenshots/0.4/accounts-en-light.png" width="380" alt="Remaining limits and sign-in status for each saved account"> | <img src="docs/screenshots/0.4/language-en-dark.png" width="380" alt="Language menu in dark mode"> |

When a session expires, the [sign-in notice](docs/screenshots/0.4/expired-en-light.png) shows when limits were last checked and offers a way to sign in again.

## Download and install

Download the official Windows x64 installer from the official website:

- **English**: [**Download Token Usage on shrimpdev.win**](https://shrimpdev.win/en/programs/token-usage/)
- **한국어**: [**개발새우(shrimpdev.win)에서 내려받기**](https://shrimpdev.win/ko/programs/token-usage/)
- **简体中文**: [在 shrimpdev.win 下载](https://shrimpdev.win/zh/programs/token-usage/) · **日本語**: [shrimpdev.win でダウンロード](https://shrimpdev.win/ja/programs/token-usage/)

Run `Token Usage_0.4.2_x64-setup.exe` to install for your Windows account. For managed deployment, choose the MSI for your language. Use the same installer format for updates. Sign in to the CLI tools you use, then choose your services on first launch.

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

- **Network destinations**
  - **Claude Code**: `api.anthropic.com/api/oauth/usage` and `…/oauth/profile`
  - **Codex**: `chatgpt.com/backend-api/wham/usage`
  - **Antigravity (`agy`)**: Google Cloud Code (`loadCodeAssist`, `retrieveUserQuotaSummary`), `googleapis.com/oauth2/v3/userinfo`, and local `agy.exe` version/fallback lookup when enabled
  - Checking for updates in Settings requests `shrimpdev.win/downloads/token-usage/latest.json`.
- **Tokens stay in Rust**: OAuth tokens are never passed to WebView, logs, notifications, or diagnostics. Diagnostics mask emails and user profile paths.
- **Account saving is off by default**: When enabled, saved logins are encrypted with Windows DPAPI under `%LOCALAPPDATA%\kr.argos.tokenusage\accounts\`. Disabling it removes saved entries.
- **Uninstall cleanup**: Settings live in `%APPDATA%\kr.argos.tokenusage` and local vault/WebView data in `%LOCALAPPDATA%\kr.argos.tokenusage`. The NSIS uninstaller cleans up startup entries and optionally removes stored app data.

## Build from source and verify

Requirements on Windows: Node.js (`>=22.13`, see `.nvmrc`), Rust MSVC toolchain (see `rust-toolchain.toml`), Visual Studio Build Tools (**Desktop development with C++**), and WebView2 Runtime.

```powershell
npm ci
npm run dev            # Development mode
npm run build          # Custom WebView2 setup EXE + MSI (src-tauri/target/release/bundle/)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-windows-bundles.ps1
```

Run the full verification suite (uses synthetic fixtures only — no real credentials or network calls):

```powershell
npm run format:check
cargo fmt --manifest-path src-tauri/Cargo.toml --all -- --check
npm run typecheck
npm run lint
npm run test:ui
npm run build:ui
npm run test:layout -- .cache/shots/layout 360x408 dist
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets --locked -- -D warnings
cargo test --locked --manifest-path src-tauri/Cargo.toml
cargo test --locked --manifest-path src-tauri/Cargo.toml --release
npm run test:desktop
```

The layout checks exercise scaling, themes, long labels, pickers and keyboard interaction in Edge. The desktop test uses a separate test application and temporary profiles. All screenshots above use synthetic data.

## Documentation

| Topic | Document |
| --- | --- |
| Release history | [Changelog](CHANGELOG.md) |
| Contributing guide | [Contributing](CONTRIBUTING.md) |
| Security & vulnerability reporting | [Security policy](SECURITY.md) |
| Brand mark attribution | [Assets notice](src-tauri/assets/README.md) |

## License

Copyright © 2026 shrimpdev. Token Usage is licensed under the GNU General Public License v3.0 (`GPL-3.0-only`). See [LICENSE](LICENSE).
