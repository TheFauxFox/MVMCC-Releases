# MVMCC-Core

The engine of **MVMCC** (Multi-Version Minecraft Chat Client): a Rust library that connects to Minecraft: Java Edition servers as a player and handles **everything** needed to join and chat, on any version, through any common server software or proxy.

Core owns the connection. Frontends ([MVMCC-UI](https://github.com/TheFauxFox/MVMCC-UI), `mvmcc-headless`) only see high-level events ("chat arrived", "player joined") and send high-level commands ("send this", "connect there"). Pings, acks, encryption, compression, signing, configuration and version differences never leave Core.

> **Status:** joins every Minecraft: Java Edition release from 1.8 to 26.4, offline and online, with signed chat from 1.19. Each version family is proven against real servers by MVMCC-CI. This README describes the design; the code is the final word.

---

## Where it fits

```
mvmcc/                      (parent repo, submodules only)
 ├─ MVMCC-Core   ← this repo: protocol engine (library + headless binary)
 ├─ MVMCC-UI     desktop frontend; uses Core
 └─ MVMCC-CI     GitHub Actions harness; proves Core against real servers
```

```
MVMCC-UI ──events/commands──► MVMCC-Core ──Minecraft protocol──► server
                                  ▲
               MVMCC-CI starts real servers and drives Core (headless) to prove it works
```

- **Core owns the socket for the entire connection.** Once encryption is on, the TCP stream is a single AES-CFB8 stream that can't be shared, so frontends never talk to the server directly.
- **Core is the thing under test.** MVMCC-CI runs `mvmcc-headless` against real vanilla, Paper and Fabric servers (directly and behind Velocity), and a version only counts as supported once CI has proven it.

---

## Goals

- **Join and chat on any common server:** vanilla, Paper, Fabric, and through Velocity, on every supported version.
- **Bleeding edge:** support new releases within hours of Mojang shipping them, through an automated packet-data pipeline. No waiting on third-party protocol libraries. Snapshots are not supported.
- **Old versions too:** from 1.8.9 through the newest release.
- **Lightweight:** runs comfortably on old laptops. A 100-connection load test checks the memory and CPU budgets.
- **Bulletproof:** unknown or changed packets never crash or desync a session. Reconnects are automatic and polite.
- **Fast:** no GC, near-zero idle CPU, and chat events delivered to the frontend immediately.

## Non-goals

- World state: chunks, entities, inventories, physics, pathfinding.
- Rendering of any kind (MVMCC-UI's job).
- Bedrock Edition.
- Modded servers that require client mods to join (Forge/NeoForge mod handshakes).
- Gameplay automation beyond what's needed to stay connected (anti-AFK is opt-in and minimal).
- Bot farms: many accounts × many servers with staggered logins.
- IPC or any local API. Frontends link Core in-process.
- Publishing to crates.io.

---

## What Core does

| Area | Responsibility |
|---|---|
| **Query** | Status ping (version, protocol, MOTD, players), legacy ping, UDP query |
| **Join** | Handshake → login → encryption (AES-CFB8) → compression (zlib) → configuration (1.20.2+) → play |
| **Configure** | Known packs, registry data (skipped or minimal), client information, brand, resource-pack responses (report accepted/downloaded/loaded), finish/ack |
| **Stay alive** | Keepalive, ping/pong, chunk-batch acks (1.20.2+), player-loaded where required, teleport confirm |
| **Chat in** | Player, system, disguised and action-bar chat, normalized into one version-independent `ChatComponent` (from legacy §-codes, JSON or NBT) |
| **Chat out** | Chat and commands, **signed** chat and commands (1.19+), message chains, last-seen tracking and acknowledgements (1.19.3+) |
| **Players** | Tab list (all eras), display names, latency |
| **Transfer / proxies** | Transfer packet + cookies (1.20.5+); Velocity server switches via re-configuration (1.20.2+) or respawn on older versions |
| **Auth** | Microsoft device-code login → Xbox Live → XSTS → Minecraft token → profile → player certificates (for signing); offline mode |
| **Drop** | Everything else (chunks, entities, particles, sounds, ...) is **skipped by length without parsing** |

---

## Design principles

1. **Decode only what chat needs; skip everything else by length.** Every packet is length-prefixed. Roughly 20-30 packets are decoded and the rest are skipped unparsed, so changes to packets Core doesn't use can never break it.
2. **Key everything by protocol number**, never by version string.
3. **Generated, not hand-written.** Packet IDs (and layouts where practical) are generated at build time from packet data extracted from Mojang's server jars. Hand-written code is reserved for *behaviour* that differs between eras.
4. **Capabilities, not version checks.** Code asks `caps.has(Capability::ConfigurationPhase)`, not `protocol >= 764`. The capability → minimum-protocol table lives in **one place** (`protocol-data/`) and is shared with MVMCC-CI.
5. **No world state.** A connection holds a state machine, crypto and compression context, the tab list, and signing/ack state. Nothing else.
6. **No `unsafe`** outside vetted dependencies. No panics on network input: every decode returns a `Result`.

### Capability boundaries (verify against data; don't trust this table blindly)

| Capability | Protocol | Version |
|---|---|---|
| Chat signing, profile keys | 759 | 1.19 |
| Signing revision | 760 | 1.19.1/1.19.2 |
| Message chains + acks (current model) | 761 | 1.19.3 |
| Configuration phase, chunk-batch acks, re-configuration | 764 | 1.20.2 |
| NBT text components | 765 | 1.20.3 |
| Transfer, cookies | 766 | 1.20.5 |

---

## Packet data pipeline (bleeding edge)

```
piston-meta version manifest (polled hourly by MVMCC-CI)
   → download server jar (sha1-verified)
   → java -DbundlerMainClass=net.minecraft.data.Main -jar server.jar --reports
   → reports/packets.json  (packet IDs per state & direction)
   → protocol-data/<protocol>/packets.json  (committed here)
   → build.rs codegen → Rust ID tables
```

- **Most releases only shuffle packet IDs or text**, which is fully automatic: MVMCC-CI's update pipeline generates `protocol-data/<protocol>/`, runs every check against the real server, and commits it with no code change.
- **Layout changes** to the chat-relevant packets are detected by diffing decompiled packet classes (jars are unobfuscated since 26.1). The pipeline then reports which packets changed and the first failing check, and the codec is patched by hand.
- **Historical versions** (before the packets report existed) are seeded **once** from PrismarineJS `minecraft-data`, then proven by CI like everything else.
- No packet data is parsed at runtime; it's all compiled in.

---

## Workspace layout

```
crates/
  mvmcc-data/       build.rs codegen from protocol-data/: ID tables, capability table, version index
  mvmcc-proto/      framing, VarInt/VarLong, NBT, zlib, AES-CFB8, packet codecs, skip-by-length
  mvmcc-auth/       Microsoft/Xbox/Minecraft auth, token cache, player certificates, offline profiles
  mvmcc-common/     shared by every protocol: events, commands, errors, transport (framing, compression, encryption, capture), sign-in
  mvmcc-v47/        Minecraft 1.8 to 1.8.9 only: login encryption, join, chat, player list, kicks, gravity, anti-AFK
  mvmcc-v777/       Minecraft 26.3 only: login, config, play, keepalive, signing, acks, transfer, packet layouts
  mvmcc-session/    front door: version check, picks the protocol crate, status ping, UDP query, reconnect delays
  mvmcc-chat/       ChatComponent model; legacy §, JSON and NBT → normalized; translation keys; plain text
  mvmcc-core/       public API facade: Client, Handle, Event, Command
bins/
  mvmcc-headless/   CLI: TOML config, JSONL logs, `login`, `conformance` mode for MVMCC-CI
protocol-data/
  capabilities.json            capability → min protocol (single source, shared with MVMCC-CI)
  index.json                   protocol → versions, java version, data source
  <protocol>/packets.json      from datagen
```

Chat-packet layouts are hand-written; CI flags layout changes for review.

### Dependencies (intended)
`tokio`, `rustls` (no OpenSSL), `reqwest` (auth), `aes` + `cfb8`, `flate2` (zlib-rs backend), `rsa` + `sha2` (signing), `serde`/`serde_json`, `uuid`, `thiserror`, `tracing`.

---

## Public API

`crates/mvmcc-core/src/lib.rs` is the facade: `connect_account`, `connect_offline`, `connect_online` and `query_status` return a `Handle` (`send_chat`, `respawn`, `disconnect`) and a stream of `Event`s (`Status`, `Chat` with plain text and styled `Span`s, `Players`, `Kicked`, `Died`, `Respawned`, `Vitals`, ...). Read the code for the exact shapes.

Planned additions: signed commands, `ClientSettings` (locale, chat mode, skin parts), and a clear error for unsupported server versions.

MVMCC-UI links `mvmcc-core` in-process. There is no IPC.

---

## `mvmcc-headless`

```toml
[[account]]
id = "main"
kind = "microsoft"                 # or "offline"
cache = "~/.mvmcc/tokens/main.json"

[[connection]]
account = "main"
server = "play.example.net"
reconnect = { initial = "5s", max = "5m", jitter = true }
log = "logs/{server}/{date}.jsonl"
```

- **`conformance` mode:** runs MVMCC-CI scenario files and emits machine-readable results **with evidence** (frame sequence numbers, decoded values, kick reasons). No evidence, no pass.
- **Frame capture:** an optional dump of every frame after decryption and decompression, used for CI fixtures and debugging.
- Anti-AFK is **off by default**, and opt-in per connection.

---

## Testing

| Layer | What |
|---|---|
| Unit | VarInt/VarLong edge cases; AES-CFB8 NIST vectors; Minecraft hex digest (`Notch` → `4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48`, `jeb_` → `-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1`, `simon` → `88e16a1019277b15d58faf0541e11910eb756f6`) |
| Fixtures | For frames captured by CI: decode matches the expected JSON, and `encode(decode(bytes)) == bytes` |
| Session | State machine driven by fixture sequences (login → config → play, transfer, re-configuration) |
| Auth | Full Microsoft → Xbox → XSTS → Minecraft → certificates flow against **recorded HTTP responses** (CI is hermetic, so real auth is covered here) |
| Conformance | **MVMCC-CI** (real servers, the source of proof) |
| Load | 100 offline connections to a local server; assert the budgets below |

### Budgets (targets, enforced by the load test)
- ≤ 2 MB memory per idle connection after login; ≤ 50 MB baseline for `mvmcc-headless`.
- Near-zero idle CPU (wake only on socket I/O and timers).

---

## Version support policy

A protocol is **supported** when MVMCC-CI's latest results show every capability required for that era as **proven** on vanilla.
- Paper, Fabric and Velocity results marked `pending-upstream` (their builds aren't out yet) **don't block** vanilla support.
- Unsupported protocols fail fast with a clear message ("server is 26.4, newest supported is 26.3"). Core never connects anyway and hopes.

---

## Known gotchas

- **Azure app registration:** new apps reportedly need Mojang approval to call the Minecraft services API. Apply early, and never ship the official launcher's client ID.
- **Token storage:** encrypt the token cache (OS keychain where available) and persist rotated refresh tokens immediately.
- **One session per account per server:** if the user joins the same server in the real game, one of the two connections gets kicked. Never reconnect in a loop on "logged in from another location".
- **Signing:** wrong acks or indices get you kicked on `enforce-secure-profile` servers.
- **Resource packs:** some servers kick clients that decline. Core reports every pack, forced or not, as accepted, downloaded and loaded without downloading it.
- **Real-world servers** add things CI can't prove: anti-bot/anti-cheat plugins, login plugins (`/login`), custom chat formats. Handle them gracefully and track them through user reports.

---

## Decisions

- **Oldest supported version:** 1.8.9.
- **Layouts:** hand-maintained, with alerts from diffing decompiled packet classes.
- **No IPC, no crates.io.**

## License

MIT
