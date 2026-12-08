<p align="center">
  <img src="assets/icon.png" width="96" alt="Rushes icon">
</p>

<h1 align="center">Rushes</h1>

<p align="center">A desktop production home for YouTube creators: plan videos, write scripts, edit with AI and upload.</p>

- **Plan** every video in a Notion-style database, as a table or a board.
- **Write** scripts in rich documents with talking points, B-roll and on-screen cues, word count and runtime.
- **Edit with AI**: hand your raw takes and script to the built-in AI editor. It drops retakes, false starts, fillers and dead air, keeps screen demos, and shows you its plan before rendering. Supports long-form videos and vertical Shorts with captions.
- **Publish** with AI help: generate title, description and tags from your script and transcript, and chat with Codex to draw thumbnails.
- **Upload** to your YouTube channels from the video's page, with resumable uploads and multiple accounts.

Everything stays on your computer: one local SQLite database and a folder per video.

## Download

Get the latest build from the repository's Releases page:

- **macOS** (Apple silicon and Intel): open `Rushes-….dmg` and drag Rushes to Applications. On first launch, right-click it and choose **Open**.
- **Linux** (x86_64): make `Rushes-….AppImage` executable and run it, or unpack `rushes-…-linux-x86_64.tar.gz` into `~/.local` with `tar -xzf rushes-…-linux-x86_64.tar.gz -C ~/.local --strip-components=1`.

Rushes checks for GitHub releases and updates itself in the background.

## Setup

- **AI editing** needs Claude Code, Codex, or Antigravity CLI, plus `ffmpeg`/`ffprobe` and an [ElevenLabs](https://elevenlabs.io) API key for transcription (configured in **Settings → AI editing**).
- **Thumbnails** need the [Codex CLI](https://github.com/openai/codex), signed in.
- **YouTube uploads** need your own free Google Cloud Desktop OAuth client with the YouTube Data API v3 enabled; paste the client ID and secret in **Settings → YouTube**.

## Build from source

Install Rust. On Linux, also install a C/C++ toolchain, CMake, `pkg-config`, and the development libraries for Fontconfig, FreeType, X11, Wayland and xkbcommon.

```sh
cargo run --release
```
