# MVMCC: Multi-Version Minecraft Chat Client

A lightweight chat client for Minecraft: Java Edition. It joins a server as a player and does chat: no world, no rendering, no gameplay beyond staying connected. It works on laptops that can barely run Minecraft.

It joins every release from **1.8 to 26.4**, offline and online, on vanilla servers and (as tested) Paper, Fabric and Velocity. Chat is signed from 1.19 on, as the game does it. **Windows x64** is the only supported platform.

## Download

Builds are published under [Releases](../../releases). The app checks for a newer version when it starts and asks before installing it; this can be switched off in Settings.

## What is here

This is a snapshot of the project's source, updated with each release.

| Folder | What it is |
|---|---|
| `MVMCC-Core` | Rust protocol engine: a library, and `mvmcc-headless` for scripting. It owns the connection: versions, encryption, compression, acknowledgements, signing, chat. |
| `MVMCC-UI` | The desktop app, built with [iced](https://iced.rs). It never touches the protocol, only high-level events and commands. |
| `MVMCC-CI` | TypeScript test harness: starts real servers and checks that Core works against each version. |

```
MVMCC-UI ──events/commands──► MVMCC-Core ──Minecraft protocol──► server
                                  ▲
                 MVMCC-CI drives Core against real servers
```

## Privacy

What the app stores and what it contacts, besides the servers you join:

- **Sign-in:** Microsoft, Xbox and Mojang services, to sign in and to join online servers. Accounts are saved in `%APPDATA%\MVMCC\accounts`, encrypted with a key kept in Windows Credential Manager. That stops a copied data folder from being read elsewhere; it does not protect against malware running as you.
- **Player heads:** for every player on a tab list, the player's UUID is requested from crafatar.com, then mc-heads.net, then minotar.net. Those services see your IP address and which UUIDs you look up. Heads are cached for 24 hours.
- **Updates:** at start the app asks GitHub for the newest release of this repository. Switch it off in Settings. Downloads are checked against a signature before they are kept.
- **Chat logs:** every server's chat, whispers included, is written as plain text to `%APPDATA%\MVMCC\logs` and never deleted by the app. What you type is not logged, so a `/login` password does not land there. Anyone who can read your files can read the logs.
- **Only when you pick them:** a chat language (downloaded from Mojang) and a chat font (from Google Fonts).

## Building

You need a recent stable Rust toolchain. Build the app from its folder, since it depends on Core by relative path:

```
cd MVMCC-UI
cargo build --release
```

`cargo test` and `cargo clippy --all-targets -- -D warnings` run in each Rust folder (`MVMCC-Core`, `MVMCC-UI`). The server tests in `MVMCC-CI` need Node 22 and a JDK (25 for the newest releases); see its README.

## License

MIT
