Brand marks for the taskbar readout and UI (also copied to `public/brands/`).

- `claude.svg`, `openai.svg`: Simple Icons (CC0), https://simpleicons.org
- `agy.png`: Antigravity product icon, taken from the installed Antigravity IDE (`resources/app/out/media/code-icon.svg`, embedded raster), downscaled to 128 px.

Logos are trademarks of their owners; used here only to label each service.

The UI bundles [Pretendard Variable 1.3.9](https://github.com/orioncactus/pretendard)
and its SIL Open Font License in `public/fonts`. Text rendering works offline.

To regenerate the NSIS and WiX artwork from the app icon on Windows, run
`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/installer-art.ps1`
from the repository root. Both installers use 24-bit BMPs with all copy rendered
by the native installer for the selected language.
