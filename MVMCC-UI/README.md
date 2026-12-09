# MVMCC-UI

The desktop app for **MVMCC** (Multi-Version Minecraft Chat Client): a lightweight, native-window chat client for Minecraft: Java Edition, built on [MVMCC-Core](https://github.com/TheFauxFox/MVMCC-Core).

Open the app, pick an account and a server, and chat. No game client, no GPU-hungry renderer, and it works on laptops that can barely run Minecraft.

> **Status:** a working Windows x64 app: sign-in, accounts, saved server list with status pings, one tab per server, chat, player list with skin heads, themes, chat logs and automatic updates. This README describes the design; the code is the final word.

---

## Where it fits

```
mvmcc/                      (parent repo, submodules only)
 ├─ MVMCC-Core   protocol engine: connection, versions, signing, everything on the wire
 ├─ MVMCC-UI     ← this repo: what the user sees and touches
 └─ MVMCC-CI     proves Core against real servers
```

**The UI never speaks the Minecraft protocol.** It asks Core to connect, receives high-level events (chat, players, status), and sends high-level commands (send chat, run command, disconnect). Core owns the socket, encryption, keepalives, acks, signing and version translation.

---

## Goals

- **Native window:** not Electron, not a webview, not a terminal.
- **Lightweight:** fast startup, low memory, near-zero idle CPU, so it's usable on old hardware.
- **Accurate chat rendering:** colours, bold/italic/underline/strikethrough/obfuscated, hover tooltips, click actions (open URL, run or suggest a command, copy), and translation keys.
- **Multi-server, multi-account:** a tab or pane per connection, all running at once.
- **Platform:** Windows x64.
- **Bundled for users:** download, run, auto-update. No installer.

## Non-goals

- Rendering the game world.
- Any protocol logic (that belongs in Core).
- Platforms other than Windows x64: no ARM64, macOS, Linux or mobile builds.
- IPC to a separate `mvmcc-headless`. The UI links Core in-process.
- Proxy awareness (current backend, queue position) and a `/login` helper.

---

## Features

### MVP
- **Accounts:** sign-in on first launch (device code shown in-app), several accounts with a switcher on the name in the top bar, tokens refreshed automatically. Offline names are a developer tool only (`MVMCC_DEV_OFFLINE=1`).
- **Server list:** add, edit and remove; status ping with MOTD, version, player count and latency.
- **Connect / disconnect**, with connection status and clear kick and error messages (e.g. "server is 26.4, newest supported is 26.3").
- **Chat view:** rich component rendering, virtualized scrollback (10k+ lines smooth), selection and copy across lines, timestamps.
- **Input bar:** send chat and commands, input history, tab completion (player names + server command suggestions).
- **Player list** from the tab list.
- **Mentions:** highlight your name and custom keywords, with desktop notifications.

### After MVP
- **Chat logs:** plaintext, vanilla-style, one file per server and account in the data folder (`logs/<server>_<name>_<date>_<time>.log`, then `.log.gz`), searchable from the account menu.
- **Per-server parsing profiles:** regex/templates that turn plugin-formatted messages (Essentials `/msg`, Discord bridges, rank prefixes) into DM threads with clean sender names.
- DM / whisper threads as separate views.
- Themes, font choice (including a Minecraft-style font; check licensing), compact mode.
- Auto-update from GitHub Releases, opt-out.

---

## Talking to Core

MVMCC-UI is Rust and links `mvmcc-core` in-process: one binary, nothing to version. `src/link.rs` runs Core on a background thread.

### Threading
- Core runs on a **tokio** runtime on background threads.
- Events are forwarded to the UI thread through a channel. **The UI thread never awaits network I/O.**
- Chat history lives in a UI-side model with a fixed capacity plus the on-disk chat log, so memory stays flat in long sessions.

---

## UI toolkit

**Iced 0.14**, with the tiny-skia software renderer. The spike is in `docs/toolkit-spike.md`. Per-span colour, a hover tooltip, 10k lines, copy, and idle CPU passed.

---

## Repo layout

```
src/
  main.rs     entry
  app.rs      app state, Message, update (screens, tabs, accounts, server list)
  chat.rs     line model and classification (player, join, leave, whisper, server, note, error)
  link.rs     background tokio thread: Core sessions per tab, sign-in, server pings, skin downloads
  store.rs    data folder: accounts/<uuid>.json, settings.json (servers, active account), skins/ cache
  logging.rs  logs/latest.log and logs/debug.log (debug builds only), the client's own, gzipped
  chatlog.rs  one chat log per server and account
  style.rs    colours and widget styles (flat, IRC-like)
  ui/         auth, top_bar, servers, chat, players, account_menu, widgets
docs/
```

### Data folder

`%APPDATA%\MVMCC`; `MVMCC_HOME` overrides it. Account files keep only the UUID and name readable; tokens and the profile key are sealed with ChaCha20-Poly1305 under a random key kept in the OS credential store (`src/vault.rs`). A data folder copied to another computer or user has to sign in again. Player heads come from Crafatar, then mc-heads.net, then minotar.net by UUID (PNG only) and are cached for a day.

Core is a path dependency on the sibling submodule in the `mvmcc` parent repo:

```toml
[dependencies]
mvmcc-core = { path = "../MVMCC-Core/crates/mvmcc-core" }
```

---

## Distribution

- **Target:** `windows-x64` only.
- **Windows:** a single `.exe` with the C runtime linked in, no installer. Code-sign it before public distribution to avoid SmartScreen warnings.
- **Auto-update:** check GitHub Releases on launch, download the matching artifact, swap on restart. Make it opt-out.

---

## Budgets (targets)

- Cold start under 1 s on a modern machine, under 3 s on old hardware.
- Under 100 MB RAM with 3 servers connected and 10k lines of scrollback each.
- Idle CPU around 0% (redraw only on events or input).

---

## Decisions

- **Toolkit:** iced 0.14.
- **Chat log format:** plaintext, vanilla-style.
- **IPC:** none; Core is linked in-process.

## Open questions

- **Ship a Minecraft-style font?** Check licensing; use a free look-alike if needed.

## License

MIT
