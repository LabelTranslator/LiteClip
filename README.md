# LiteClip

Ultra-lightweight Rust desktop game clipper for Windows with **Squads & Albums**, **Friends by username**, and **embedded Chat & Voice Calling** (Opus + RNNoise) — built to replace heavy clippers and Discord while keeping your FPS high.

**[Download LiteClip.exe](https://liteclip.labeltranslator.com/download)** (or visit **[liteclip.labeltranslator.com](https://liteclip.labeltranslator.com)**)

Run `LiteClip.exe` — it installs itself automatically (no admin rights needed), downloads its video engine (FFmpeg) once on first start, and auto-updates itself whenever a new update is pushed.

## Features

- **Low-RAM Native Rust Engine**: Hardware-encoded gameplay replay buffer (NVIDIA NVENC, AMD AMF, Intel QSV) with separate Game, Discord/Chat, Mic, and per-friend `Voice: <Name>` audio tracks.
- **Instant Hotkeys**: **F8** saves a 720p clip, **Shift+F8** saves full quality. Customize up to 6 hotkeys with per-hotkey lengths.
- **Multi-Track Timeline Editor**: Watch, trim, mix individual audio tracks, rename, favorite, search, copy for Discord (`Ctrl+V`), get shareable links, or import Medal clips.
- **Friends & Direct Calls**: Create a username in 5 seconds, add friends by username, DM them, or jump into a 1-on-1 low-latency voice call.
- **Squads & Albums**: Create Squads with your friends, organize shared clips into Albums, react, comment, and chat or hang out in persistent voice rooms.
- **Automatic Updates**: Pushes to `main` automatically build and publish a new GitHub Release via GitHub Actions, and every installed LiteClip updates itself automatically.

## First Start

Windows may show **"Windows protected your PC"** because LiteClip isn't code-signed. Click **More info** -> **Run anyway**.

On first launch, LiteClip automatically downloads its video engine (FFmpeg, ~83 MB) once.

## Uninstall

Windows Settings -> Apps -> **LiteClip** -> Uninstall. Your clips stay safely in `Videos\LiteClip`.
