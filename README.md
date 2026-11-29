# LiteClip (Rust Rewrite — v2.0.0)

Native Rust rewrite of LiteClip with full v1.0.9 recording/editing parity plus **Squads & Albums** and embedded **Chat & Voice Calling** hosted on your Mac mini.

## Workspace Layout

- `crates/liteclip-protocol` — Shared REST/WebSocket models and 20-byte binary voice packet framing (`UDP` + `WebSocket` fallback).
- `crates/liteclip-server` — Native Axum + SQLite WAL + HTTP Range (`206`) streaming + WebSocket hub + UDP/WS cross-bridged voice relay (deployed via `launchd` on Mac mini).
- `crates/liteclip-core` — Config (`settings.txt` compatible), GPU encoder detection, DXGI-resilient MPEG-TS ring buffer, WASAPI + per-friend `VoiceTrackRecorder`, multi-segment `ClipSaver`, `library.json`-compatible Library, Share (`Copy for Discord`, `Get link`, `Trim`), Medal.tv importer, and native FFmpeg+CPAL multi-track `ClipPlayer`.
- `crates/liteclip-net` — Async REST/WS client and pure-Rust real-time Voice Engine (`cpal` + `opus2`/`mousiki` + `nnnoiseless` RNNoise + VAD/PTT + JitterBuffer + UDP/WS dual transport).
- `crates/liteclip-app` — Native `eframe`/`egui` GPU desktop app + Windows system tray & global hotkeys.

## Running

- **Desktop App:** `target\release\LiteClip.exe`
  - Reads your existing `C:\Users\filip\Videos\LiteClip` library and `%APPDATA%\LiteClip\settings.txt` directly.
  - Defaults to Mac mini server `http://100.108.251.44:8480` (UDP voice `:8481`).
  - Run headless diagnostics: `LiteClip.exe --smoke-test`
  - Start hidden in system tray: `LiteClip.exe --minimized`
- **Mac mini Server (`launchd`):**
  - Binary: `~/liteclip-server/target/release/liteclip-server`
  - Service: `~/Library/LaunchAgents/com.liteclip.server.plist`
  - Data & Logs: `~/liteclip-data/` (`liteclip.db`, `clips/`, `thumbs/`, `attachments/`, `server.log`)
  - Ports: TCP `8480` (HTTP/WS), UDP `8481` (Voice)

## Building & Testing

```powershell
cargo test --workspace
cargo build --release -p liteclip-app
# Live Mac mini E2E test over Tailscale:
cargo test -p liteclip-net --test live_macmini_e2e -- --ignored --nocapture
```
