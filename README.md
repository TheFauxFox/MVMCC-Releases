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

## Building

You need a recent stable Rust toolchain. Build the app from its folder, since it depends on Core by relative path:

```
cd MVMCC-UI
cargo build --release
```

`cargo test` and `cargo clippy --all-targets -- -D warnings` run in each Rust folder (`MVMCC-Core`, `MVMCC-UI`). The server tests in `MVMCC-CI` need Node 22 and a JDK (25 for the newest releases); see its README.

## License

MIT
