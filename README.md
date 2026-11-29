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
  - Connects automatically out-of-the-box to **`https://liteclip.labeltranslator.com`** (no Tailscale or server config required for friends).
  - Reads your existing `C:\Users\filip\Videos\LiteClip` library and `%APPDATA%\LiteClip\settings.txt` directly.
  - Add friends by username in **Friends**, start 1-on-1 DM voice calls, or add friends directly to any Squad by username.
  - Run headless diagnostics: `LiteClip.exe --smoke-test`
  - Start hidden in system tray: `LiteClip.exe --minimized`
- **Mac mini Server + Cloudflare Tunnel (`launchd`):**
  - Server service: `~/Library/LaunchAgents/com.liteclip.server.plist` (`~/liteclip-server/target/release/liteclip-server`)
  - Tunnel service: `~/Library/LaunchAgents/com.liteclip.tunnel.plist` (`https://liteclip.labeltranslator.com` -> `http://127.0.0.1:8480`)
  - Data & Logs: `~/liteclip-data/` (`liteclip.db`, `clips/`, `thumbs/`, `attachments/`, `server.log`)

## Building & Testing

```powershell
cargo test --workspace
cargo build --release -p liteclip-app
# Live Mac mini E2E test over Tailscale:
cargo test -p liteclip-net --test live_macmini_e2e -- --ignored --nocapture
```
