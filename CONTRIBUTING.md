# Contributing to Token Usage

## Development environment

Install on Windows:

- **Node.js** matching `.nvmrc` (22.13+) and npm
- **Rust** matching `rust-toolchain.toml` (MSVC toolchain, plus `clippy` and `rustfmt`)
- **Visual Studio Build Tools** with **Desktop development with C++** and Windows SDK
- **Microsoft Edge WebView2 Runtime**

Install dependencies from the repository root:

```powershell
npm ci
npm run dev
```

## Code style

Run `npm run format` for frontend code and scripts. Run `cargo fmt --manifest-path src-tauri/Cargo.toml --all` for Rust. Use the shared typography, spacing and color variables in `src/styles/tokens.css`. Use controls from `src/components/controls.tsx` and supply user-facing strings for all four locales in `src/lib/i18n/`.

## Verification checks

Run the local checks before opening a pull request. All tests use synthetic fixtures and never require real CLI credentials or live network access.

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
npm run test:desktop
```

## Windows packages

Run `npm run build` on Windows x64. The npm postbuild step embeds the Tauri NSIS package in the custom WebView2 setup executable. Running Tauri directly skips this step. Use `npm run postbuild` to rebuild the wizard from an existing NSIS package. Keep the version in `installer/Cargo.toml` and its lockfile in sync with the app.

The launcher in `installer/` adapts the GPL-3.0-only Windows installer from shrimpdev's Molliplog project. The interface, startup integration, shortcut checks and version guard are specific to Token Usage. If WebView2 cannot initialize, the launcher offers the embedded NSIS wizard. The MSI packages use WiX.

Run the installer tests and verify the final packages without installing them.

```powershell
cargo test --locked --manifest-path installer/Cargo.toml
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-windows-bundles.ps1
```

Pass `-CopyDirectory <folder>` to compare the copies in that folder with the local build using SHA-256.

## Opening a pull request

Keep each pull request focused on a single change. Explain why the change is needed, list the exact commands you ran, and attach synthetic-data screenshots for visible UI changes. Report security issues privately via [SECURITY.md](SECURITY.md).

By submitting a contribution, you agree to license it under the GNU General Public License version 3 only (`GPL-3.0-only`). See [LICENSE](LICENSE).

## 한국어 요약

`.nvmrc`·`rust-toolchain.toml`에 맞는 Node.js, Rust(MSVC), Visual Studio C++ 빌드 도구, WebView2를 준비한 뒤 `npm ci`로 의존성을 설치하세요. PR을 열기 전에 `format:check`, `cargo fmt`, `typecheck`, `lint`, `test:ui`, `test:layout`, `cargo clippy`, `cargo test`, `test:desktop`을 실행해 통과 여부를 함께 적어 주세요. 모든 기여에는 프로젝트와 같은 `GPL-3.0-only` 라이선스가 적용됩니다.
