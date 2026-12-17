# Changelog

All notable changes to Token Usage are documented in this file.

Official Windows installers are distributed on [shrimpdev.win](https://shrimpdev.win/en/programs/token-usage/) ([한국어](https://shrimpdev.win/ko/programs/token-usage/)).

## [0.4.2] - 2026-12-17

- Show Antigravity limits from the signed-in CLI without a false permissions warning when the quota summary endpoint returns 403.

## [0.4.1] - 2026-12-17

- Detect Antigravity CLI sign-ins stored in the unified Windows credential entry so usage refreshes after login.
- Recover interrupted account switches using the original credential entry after a CLI upgrade.

## [0.4.0] - 2026-12-17

### Changed

- Aligned quota rows, account actions and timestamps. The current account appears first. Saved accounts can show separate sign-in, rate limit and lookup failures.
- Unified type, spacing and colors across light, dark and high contrast themes. The language and settings menus support keyboard navigation and native fallback.
- Added a custom Windows setup EXE with a light and dark WebView2 interface, startup and desktop options, version checks and an embedded NSIS fallback. Added localized MSI packages in English, Korean, Simplified Chinese and Japanese.

### Fixed

- Read Windows 11 taskbar button boundaries, leave space for shell changes and move to the overlay when there is no safe position. Recover from lost window state and retry interrupted shell measurement.
- Made the entire widget clickable, including the gaps between services. Clicking the widget immediately after a flyout closes can reopen it.
- Isolated provider refreshes, preserved results across concurrent requests and rechecked status on resume. Manual refresh respects rate limits and the Antigravity CLI permission.
- Prevented late account responses from replacing newer sign-ins. Limited concurrent saved-account checks and recovered from lost IPC responses.

### Development

- Added shared format checks, browser layout checks and synthetic tests for keyboard focus, refresh recovery and taskbar rendering at several display scales.

## [0.3.0] - 2026-12-09

### Changed
- Redesigned the desktop flyout around a **Command Rail** left icon sidebar with status dots, a streamlined topbar (`Left %` / `Used %` toggle, pin, close), and a compact refresh button in the rail.
- Redesigned the Windows taskbar widget and floating overlay into a **Command Capsule** showing per-service icons, SemiBold percentages, and slim brand/status micro progress bars.
- Removed speculative depletion-time estimates, pace ticks, and redundant readout chrome for a cleaner at-a-glance layout.
- Updated Settings layout to place visible-service toggles at the top alongside segmented controls for metric, theme, and display mode.

### Added
- **Theme switcher**: System, Dark, and Light modes across the entire flyout.
- **First-run onboarding**: Choose which services (Claude Code, Codex, Antigravity) to track right away.
- **Saved account tools**: Check remaining limits across all saved accounts in one click and assign custom account aliases.
- **More controls**: Manual, 1-minute, and 2-minute refresh intervals; configurable global open shortcut; custom warning/critical alert thresholds; always-on-top window pin.

### Fixed
- Fixed taskbar and overlay hover tooltips displaying raw nanosecond ISO timestamps; tooltips now cleanly show only the service name and percentage/status.
- Added backend safeguard preventing all services from being hidden simultaneously.

## [0.2.0] - 2026-12-04

### Added
- Choice of taskbar widget, floating on-screen overlay, or disabled readout, with automatic fallback to overlay when taskbar space is unavailable.
- Right-click context menu on the readout for instant refresh, display-mode switching, and refresh interval selection.
- Optional reset notifications when a low limit recovers.
- In-app language switcher for English, Korean, Simplified Chinese, and Japanese.

### Changed
- Unified card percentages with the taskbar readout and defaulted quota alerts to off on fresh installs.

### Fixed
- Fixed duplicate Codex saved-account row when upgrading from v0.1.0.

## [0.1.1] - 2026-12-02

### Changed
- Increased default window height and refined settings, alert badges, and account list layout.

### Fixed
- Prevented duplicate Antigravity saved entries across repeated logins.
- Distinguished Windows Credential Manager storage and ephemeral sessions for Codex.
- Fixed stale values appearing current after switching accounts following a failed refresh, and improved high-DPI / multi-monitor positioning.

## [0.1.0] - 2026-11-23

### Added
- Initial Windows taskbar widget for Claude Code, Codex, and Antigravity remaining plan limits.
- Optional low-quota Windows notifications, DPAPI-encrypted saved account switching, and 4-language UI (`en`, `ko`, `zh`, `ja`).
