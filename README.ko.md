<p align="center"><img src="src-tauri/icons/128x128.png" width="88" alt="Token Usage"></p>
<h1 align="center">Token Usage</h1>
<p align="center"><strong>Claude Code</strong>, <strong>Codex</strong>, <strong>Antigravity</strong>의 남은 요금제 한도를 Windows 작업표시줄과 화면 위 캡슐 막대로 확인하고 저장된 계정을 안전하게 전환하는 데스크톱 앱입니다.</p>

<p align="center">
  <a href="https://shrimpdev.win/ko/programs/token-usage/"><img alt="shrimpdev.win 다운로드" src="https://img.shields.io/badge/Download-shrimpdev.win-0f6cbd"></a>
  <a href="https://github.com/shrimpdev-win/token-usage/actions/workflows/ci.yml"><img alt="CI Checks" src="https://github.com/shrimpdev-win/token-usage/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="GPL-3.0-only" src="https://img.shields.io/badge/License-GPL--3.0-blue"></a>
  <a href="https://shrimpdev.win/ko/programs/token-usage/"><img alt="Version v0.4.0" src="https://img.shields.io/badge/Version-v0.4.0-326d54"></a>
  <img alt="Tauri 2 · Rust · React 19" src="https://img.shields.io/badge/Stack-Tauri%202%20%C2%B7%20Rust%20%C2%B7%20React%2019-43556c">
  <img alt="Windows x64" src="https://img.shields.io/badge/Platform-Windows%20x64-0078d4">
  <img alt="EN · KO · ZH · JA" src="https://img.shields.io/badge/Languages-EN%20%C2%B7%20KO%20%C2%B7%20ZH%20%C2%B7%20JA-654e88">
</p>

<p align="center">
  <strong><a href="https://shrimpdev.win/ko/programs/token-usage/">공식 사이트 및 Windows 다운로드 (shrimpdev.win)</a></strong> · <a href="https://shrimpdev.win/en/programs/token-usage/">English Download Page</a>
</p>

[English](README.md) | **한국어**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/0.4/home-ko-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/0.4/home-ko-light.png">
  <img src="docs/screenshots/0.4/home-ko-light.png" alt="Token Usage 위젯, 세 서비스의 잔량과 Claude Code 한도 상세 화면" width="100%">
</picture>

## 왜 Token Usage인가요?

Windows 작업표시줄에서 **Claude Code**, **Codex**, **Antigravity**의 남은 한도를 확인하세요. 위젯을 클릭하면 서비스별 리셋 시각과 저장한 계정을 볼 수 있습니다. 계정 저장은 선택 사항이며, 저장한 로그인 정보는 현재 Windows 사용자의 DPAPI로 암호화됩니다.

## 주요 기능

| 기능 | 설명 |
| --- | --- |
| **작업표시줄과 오버레이** | 앱 아이콘과 알림 영역 사이에 위젯을 배치합니다. 공간이 부족하거나 아이콘 경계를 읽기 어려운 동안에는 화면 위 오버레이로 표시합니다. 우클릭하면 표시 방식을 바꾸거나 새로고침할 수 있습니다. |
| **서비스별 한도** | 왼쪽 서비스 아이콘을 선택하면 한도별 잔량, 리셋 시각, 이전 값의 기준 시각을 볼 수 있습니다. 상단에서 남은 비율과 사용한 비율을 전환할 수 있습니다. |
| **테마 & 쓸 서비스 선택** | **시스템 · 다크 · 라이트** 테마를 지원하며, 첫 실행 온보딩이나 설정 최상단에서 표시할 서비스만 켜고 끌 수 있습니다. |
| **저장 계정** | 현재 계정을 맨 위에 표시합니다. 전체 잔량을 한 번에 조회하고, 계정별 조회 실패나 로그인 만료를 확인하세요. 계정명을 누르면 별칭을 편집할 수 있습니다. |
| **알림 & 조회 주기** | 기본 꺼짐 상태인 한도 알림(경고·위험 비율 사용자 지정, 기본 20%·5%)과 리셋 회복 알림을 지원합니다. 수동·1·2·5·15·30·60분 조회 주기와 창 열기 전역 단축키를 설정할 수 있습니다. |
| **4개 언어 지원** | 한국어, English, 简体中文, 日本語 UI와 설치 마법사를 기본 제공합니다. |

| 저장 계정 | 언어 선택 |
| :---: | :---: |
| <img src="docs/screenshots/0.4/accounts-ko-light.png" width="380" alt="잔량과 전환 버튼, 다시 로그인해야 하는 계정"> | <img src="docs/screenshots/0.4/language-ko-dark.png" width="380" alt="다크 모드에서 언어를 선택하는 메뉴"> |

[로그인 만료 안내](docs/screenshots/0.4/expired-ko-light.png) · [새 설치](docs/screenshots/0.4/setup-ko.png) · [업데이트](docs/screenshots/0.4/setup-ko-update.png) · [설치 완료](docs/screenshots/0.4/setup-ko-done.png)

스크린샷의 계정과 한도는 모두 예시입니다.

## 다운로드 및 설치

공식 Windows x64 설치 파일은 개발새우 공식 사이트에서 내려받을 수 있습니다.

- **한국어**: [**개발새우(shrimpdev.win)에서 내려받기**](https://shrimpdev.win/ko/programs/token-usage/)
- **English**: [**Download Token Usage on shrimpdev.win**](https://shrimpdev.win/en/programs/token-usage/)
- **简体中文**: [在 shrimpdev.win 下载](https://shrimpdev.win/zh/programs/token-usage/) · **日本語**: [shrimpdev.win でダウンロード](https://shrimpdev.win/ja/programs/token-usage/)

현재 Windows 계정에 설치하려면 `Token Usage_0.4.0_x64-setup.exe`를 실행하세요. 설치 창에서 자동 시작과 바탕 화면 바로가기를 선택할 수 있습니다. WebView2 설치 화면을 열 수 없으면 기본 NSIS 설치 마법사로 전환됩니다. 관리자가 일괄 배포할 때는 해당 언어의 MSI를 사용할 수 있습니다. 업데이트할 때는 기존 설치와 같은 형식을 사용하세요.

### 단축키

| 단축키 | 동작 |
| --- | --- |
| `F5` / `Ctrl+R` | 표시 중인 모든 서비스 새로고침 |
| `Ctrl+1…9` | 왼쪽 레일의 해당 탭으로 이동 |
| `Ctrl+,` | 설정 열기 |
| 사용자 지정 전역 단축키 | 어느 앱에서나 Token Usage 창 열기/닫기 (설정에서 지정) |

## 주의 — 비공식 API

이 앱은 각 서비스가 공식 문서로 공개하지 않은 내부 엔드포인트를 기존 CLI 로그인 토큰으로 호출합니다. 서비스 측 정책이나 API가 예고 없이 변경되어 동작하지 않을 수 있으며, 약관에 따라 제3자 앱의 구독 토큰 사용이 제한될 수 있습니다. 사용 전 각 서비스의 약관을 확인하고 본인 책임 하에 사용해 주세요.

## 데이터와 개인정보 보호

- **통신 대상**
  - **Claude Code**: `api.anthropic.com/api/oauth/usage`, `…/oauth/profile`
  - **Codex**: `chatgpt.com/backend-api/wham/usage`
  - **Antigravity (`agy`)**: Google Cloud Code (`loadCodeAssist`, `retrieveUserQuotaSummary`), `googleapis.com/oauth2/v3/userinfo`, 필요 시 로컬 `agy.exe` 조회
  - 설정에서 새 버전을 확인할 때 `shrimpdev.win/downloads/token-usage/latest.json`을 조회합니다.
- **토큰은 Rust 내부에서만 사용**: OAuth 토큰은 화면(WebView), 로그, 알림, 진단 정보에 포함되지 않으며, 진단 정보는 이메일과 사용자 경로를 마스킹합니다.
- **계정 저장 기본 꺼짐**: 설정에서 켰을 때만 Windows DPAPI로 암호화해 `%LOCALAPPDATA%\kr.argos.tokenusage\accounts\`에 보관하며, 끄면 저장본을 삭제합니다.
- **제거 시 데이터 위치**: 설정은 `%APPDATA%\kr.argos.tokenusage`, 저장된 로그인·복구 기록·WebView 데이터는 `%LOCALAPPDATA%\kr.argos.tokenusage`에 저장되며 NSIS 제거 프로그램에서 함께 정리할 수 있습니다.

## 소스에서 빌드 및 검증

Windows 환경에서 `.nvmrc`(Node.js 22.13+), `rust-toolchain.toml`(Rust MSVC 툴체인), Visual Studio C++ 빌드 도구, WebView2 런타임이 필요합니다.

```powershell
npm ci
npm run dev            # 개발 실행
npm run build          # WebView2 커스텀 설치 EXE + MSI (src-tauri/target/release/bundle/)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-windows-bundles.ps1
```

전체 검증 명령 (합성 픽스처만 사용하며 실제 로그인이나 외부 네트워크 없이 실행됩니다):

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

레이아웃 검사는 가상 계정으로 Edge에서 화면 배율, 테마, 긴 텍스트, 메뉴와 키보드 동작을 확인합니다. 데스크톱 검사는 별도 테스트 앱과 임시 프로필을 사용합니다.

## 문서

| 항목 | 링크 |
| --- | --- |
| 버전별 변경 기록 | [Changelog](CHANGELOG.md) |
| 기여 안내 | [Contributing](CONTRIBUTING.md) |
| 보안 정책 및 취약점 제보 | [Security policy](SECURITY.md) |
| 브랜드 아이콘 출처 | [Assets notice](src-tauri/assets/README.md) |

## 라이선스

Copyright © 2026 shrimpdev. Token Usage는 GNU General Public License v3.0 (`GPL-3.0-only`) 라이선스로 배포됩니다. [LICENSE](LICENSE)
