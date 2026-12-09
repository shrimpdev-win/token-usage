# Security policy

## Report a vulnerability

Email **shrimpdev001@gmail.com** privately. Include the Token Usage version, Windows version, affected feature, steps to reproduce using synthetic data, and the observed impact. Never attach real OAuth tokens, credential files, or unredacted personal paths/emails. Please coordinate public disclosure with the maintainer.

## Data and security model in v0.3.0

- **No telemetry or third-party servers.** Token Usage only contacts the official quota/profile endpoints for the CLI tools you enable (`api.anthropic.com`, `chatgpt.com`, and Google Cloud Code / `googleapis.com` for Antigravity).
- **Rust-only token handling.** OAuth tokens are read and sent strictly inside the Rust backend and are never exposed to the WebView DOM, logs, notifications, or diagnostics. Diagnostics mask emails and local user paths.
- **Opt-in encrypted account vault.** Account saving is **off by default** on fresh installs. When enabled, credentials are sealed with Windows DPAPI (current-user scope, application entropy) under `%LOCALAPPDATA%\kr.argos.tokenusage\accounts\`. Turning account saving off deletes saved entries and supports leftover cleanup.
- **Transactional account switching.** Before switching or deleting a saved account, the backend re-verifies the target CLI home and current credential, keeps an encrypted rollback journal (`recovery\`) until replacement completes, and leaves no plaintext backup files.
- **Scoped WebView CSP.** Production builds enforce a strict Content Security Policy restricting network connections to Tauri IPC endpoints. See [`src-tauri/tauri.conf.json`](src-tauri/tauri.conf.json).
