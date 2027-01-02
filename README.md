<p align="center">
  <img src="assets/logo/miny-logo.svg" alt="Miny" height="72">
</p>

<p align="center">
  <b>A lightweight desktop workspace for running Claude Code, Codex and agy side by side.</b><br>
  Written from scratch in Rust. Uses a fraction of the memory and CPU of Electron-based alternatives.
</p>

<p align="center">
  <a href="README.tr.md">Türkçe okumak için tıklayın → README.tr.md</a>
</p>

---

## Why Miny

Terminal AI agents are great, but running three or four of them in an Electron workspace costs over a gigabyte of RAM before the agents themselves start. Miny is built around one priority: **use as little memory, CPU and GPU as possible**.

| | Miny | Electron-based agent workspace |
|---|---|---|
| Idle memory of the app itself | **~85–110 MiB** | ~1.2 GB (measured on the same machine) |
| Idle CPU | **~0 %** (event-driven, no polling loop) | continuous |
| Rendering | CPU software renderer, damage-based (GPU optional later) | Chromium compositor + GPU process |

Numbers are from one Windows 11 machine (see [`docs/OLCUMLER.md`](docs/OLCUMLER.md) for the method). The agent CLIs you run inside Miny (for example `claude`, roughly 450 MB each) are counted separately: Miny does not shrink them, it just stops adding a gigabyte on top.

## Features

- **Multiple real terminal sessions in one window** (ConPTY + `alacritty_terminal`): Claude Code, Codex CLI, agy and a plain shell, with tabs, a session list grouped by project, search (`Ctrl+K`) and `Ctrl+T` for a new session.
- **Closing a tab does not kill the session.** Sessions keep running and can be reopened from the list. Closing the app asks first, then shuts every session's process tree down cleanly (Windows Job Objects, no orphans).
- **Per-session RAM** shown in the list, and a calm yellow warning when a session grows too large, with a one-click "restart and continue" (`--continue`). Never automatic.
- **Per-session MCP.** No MCP servers by default. Pick servers for one session, save, and only that session restarts with `--mcp-config --strict-mcp-config`. Miny checks which servers are really running.
- **Quota strip** for Claude (5-hour and weekly), Codex and agy, read locally from each tool's own data (no credentials are ever read), shown as *used* or *remaining* (your choice).
- **Folder picker** (native dialog or drag and drop), **image paste** (`Ctrl+V` saves the clipboard image and hands the path to the agent), **session restore** after a restart.
- **Themes:** Mint, Blue, Pink, Red, Black (OLED), White, with spring-based, low-cost animations that only render while something is moving.
- **Ministür view (experimental):** a chat-style view of the active session, with optional mascots for Claude, Codex and agy that react to what the agent is doing.
- **Ministür that feels integrated:** interactive agent screens such as `/resume` and `/model` open as the real terminal with every key forwarded, live status (working verb, elapsed time, tokens), Markdown tables, bold text, quotes and task lists, reasoning rows, the to-do list and a per-turn token footer.
- **Quiet finish sound:** a short system notification sound when an agent finishes its work (Settings, on by default).
- **Install and sign in from Settings:** one button per tool (Claude Code, Codex, agy) installs it via winget / npm or starts its sign-in.
- Fonts: Figtree (UI) and JetBrains Mono (terminal).

## Status

Early and experimental (`0.1.x`). Windows 10 (1809+) and Windows 11 only: it uses ConPTY and Win32 APIs directly. It is developed with heavy use of coding agents and audited in rounds; expect rough edges. Issues and pull requests are welcome.

## Build

Requirements: Windows, a recent stable Rust toolchain (edition 2024) and the MSVC build tools.

```powershell
cargo build --release
```

The app is `target\release\ade-app.exe`. Keep `miny-status.exe` and `miny-room.exe` (built in the same folder) next to it: Claude Code's status line uses `miny-status.exe` to report quota to Miny, and agents in a shared room use `miny-room.exe` as their local MCP bridge.

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Workspace layout:

| Crate | Purpose |
|---|---|
| `ade-core` | display list + CPU painter (tiny-skia, fontdue), no windowing |
| `ade-ui` | screens, components, themes, motion system |
| `ade-term` | PTY session wrapper (ConPTY, exit codes, Job Objects) |
| `ade-sessions` | session manager, process-tree RAM measurement, agent launch |
| `ade-state` | persisted settings and session state (UTF-8 JSON, allow-listed fields only) |
| `ade-usage` | local quota / context readers for Claude, Codex, agy |
| `ade-app` | the application (winit + softbuffer) |
| `miny-status` | tiny helper binary for Claude Code's status line |
| `miny-room` | tiny local MCP bridge binary for agents in a shared room |

Design notes live in [`docs/`](docs/) (architecture, display-list API, measurements, data sources; currently written in Turkish).

## Privacy

Miny runs entirely on your machine. It does not read your agent credentials or tokens and sends nothing about you anywhere. The only network requests are the `agy usage` call that the agy CLI makes itself (on startup or on request) and a single request to the GitHub Releases API to check for a newer Miny (at most every 12 hours; set `MINY_NO_UPDATE_CHECK=1` to turn it off). Updates are downloaded only from this repository's releases and verified against the SHA-256 published in the release notes before anything is installed. Miny persists only an allow-listed set of fields (agent type, folder, title, the conversation id used to reopen exactly that conversation, window and settings state, last known quota numbers). Conversation text is never written to disk by Miny.

## License and credits

MIT, see [`LICENSE`](LICENSE). Bundled fonts (Figtree, JetBrains Mono) are under the SIL Open Font License; see [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

"Claude", "Claude Code", "Codex", "OpenAI", "Antigravity", "agy" and "Gemini" are trademarks of their respective owners. Miny is an independent project and is not affiliated with or endorsed by them. The brand icons and the mascots (small original tribute drawings) are used only to identify the tools Miny hosts.
