# Packaging

Every package holds the three programs: `pigeon-desktop` (desktop app), `pigeon` (terminal app and CLI) and `pigeond` (background service). Build the release binaries first:

```sh
cargo build --release --workspace
```

| Package | Command | Notes |
|---|---|---|
| Debian/Ubuntu `.deb` | `cargo install cargo-deb` then `cargo deb -p pigeon-gui --no-build` | Output in `target/debian/`. Depends on libc6 and libxkbcommon0. |
| AppImage | `packaging/linux/appimage.sh` | Needs `appimagetool` on PATH (or `APPIMAGETOOL=…`). Without it the script stops after building the AppDir. `Pigeon.AppImage` opens the desktop app; `Pigeon.AppImage pigeon …` runs the CLI. |
| macOS `.app` + `.dmg` | `packaging/macos/bundle.sh` (on macOS) | Signed ad hoc. Set `SIGN_IDENTITY` to sign with a Developer ID; notarize separately. |
| Windows `.msi` | `cargo install cargo-wix` then `cargo wix -p pigeon-gui --no-build --nocapture` | Needs the WiX Toolset 3. Installs to Program Files, adds a Start menu entry and puts the folder on PATH. Definition: `crates/pigeon-gui/wix/main.wxs`. |

`.github/workflows/release.yml` builds all four for a `v*` tag and attaches them to a draft GitHub release.

Files here: `icons/` (app icon as SVG and PNG sizes), `linux/` (desktop entry, AppStream metadata, AppImage script), `macos/bundle.sh`, `windows/` (`pigeon.ico`, installer license page).

What has been checked: the `.deb` was built and its programs run from the unpacked package on Linux, and the AppDir builds and its launcher works. The macOS script and the Windows installer have not been run yet; the first CI run of the release workflow is their test.
