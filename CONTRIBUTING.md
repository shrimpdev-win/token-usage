# Contributing to Token Usage

## Development environment

Install on Windows:

- **Node.js** matching `.nvmrc` (22.13+) and npm
- **Rust** matching `rust-toolchain.toml` (MSVC toolchain, plus `clippy`)
- **Visual Studio Build Tools** with **Desktop development with C++** and Windows SDK
- **Microsoft Edge WebView2 Runtime**

Install dependencies from the repository root:

```powershell
npm ci
npm run dev
```

## Verification checks

Run the local checks before opening a pull request. All tests use synthetic fixtures and never require real CLI credentials or live network access.

```powershell
npm run typecheck
npm run lint
npm run test:ui
npm run build:ui
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets --locked -- -D warnings
cargo test --locked --manifest-path src-tauri/Cargo.toml
npm run test:desktop
```

## Opening a pull request

Keep each pull request focused on a single change. Explain why the change is needed, list the exact commands you ran, and attach synthetic-data screenshots for visible UI changes. Report security issues privately via [SECURITY.md](SECURITY.md).

By submitting a contribution, you agree to license it under the GNU General Public License version 3 only (`GPL-3.0-only`). See [LICENSE](LICENSE).

## 한국어 요약

`.nvmrc`·`rust-toolchain.toml`에 맞는 Node.js, Rust(MSVC), Visual Studio C++ 빌드 도구, WebView2를 준비한 뒤 `npm ci`로 의존성을 설치하세요. PR을 열기 전에 `typecheck`, `lint`, `test:ui`, `cargo clippy`, `cargo test`, `test:desktop`을 실행해 통과 여부를 함께 적어 주세요. 모든 기여에는 프로젝트와 같은 `GPL-3.0-only` 라이선스가 적용됩니다.
