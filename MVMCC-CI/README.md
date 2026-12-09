# MVMCC-CI

The **proof** for **MVMCC** (Multi-Version Minecraft Chat Client): a GitHub Actions harness that starts real Minecraft servers and drives [MVMCC-Core](https://github.com/TheFauxFox/MVMCC-Core) against them, to prove beyond reasonable doubt that Core can **join, stay connected and chat** on:

- **vanilla**, **Paper** and **Fabric** servers
- each of those **behind a Velocity proxy**
- every supported Minecraft: Java Edition release, including new releases within hours of Mojang publishing them

> **Status:** every Minecraft: Java Edition release from 1.8 to 26.4 is proven on vanilla; 26.4 also on Paper, Fabric and Velocity to Paper; Velocity to Fabric is proven on 26.3 (FabricProxy-Lite has no 26.4 build yet). The tests run on the maintainer's machine (`npm run <target>`), not in hosted CI. This README describes the design; the code is the final word.

---

## Where it fits

```
mvmcc/                      (parent repo, submodules only)
 ├─ MVMCC-Core   the system under test (library + `mvmcc-headless` binary)
 ├─ MVMCC-UI     desktop frontend; consumes Core
 └─ MVMCC-CI     ← this repo: orchestrates servers, drives Core, publishes proof
```

- **Core is the client under test.** CI builds `mvmcc-headless` and runs it in `conformance` mode against real servers.
- **The real server is the referee.** A wrong encoding gets rejected or kicked by vanilla/Paper/Fabric/Velocity, so a pass means something.
- **CI also feeds Core's data pipeline:** it watches Mojang for new versions, runs the server's data generator, and opens PRs on MVMCC-Core with new packet data.

---

## Goals

- **Proof, not vibes:** every claimed capability needs passing positive tests, **negative tests the server rejects**, and recorded **evidence**.
- **Fully hermetic:** no Microsoft accounts, no secrets, no Mojang API calls. The only network access is downloading jars (cached).
- **Bleeding edge:** new releases are tested automatically. Snapshots are not a supported target.
- **Any common server:** vanilla, Paper, Fabric, and Velocity in front of Paper/Fabric backends.

## Non-goals

- Testing gameplay protocol (chunks, entities, inventories).
- Real Microsoft/Xbox login (Core covers it with recorded-response tests).
- Modded servers that require client mods (Forge/NeoForge).
- Arbitrary third-party plugins (anti-cheat, login plugins). Those are tracked through user reports, not CI.

---

## What must be proven

| Area | What's covered |
|---|---|
| **Querying** | Status ping, legacy ping, UDP query (`enable-query=true`) |
| **Joining** | Handshake → login → encryption → compression → configuration → play |
| **Configuring** | Configuration phase (1.20.2+), forced resource pack responses, client info, brand |
| **Staying alive** | Keepalive, ping/pong, chunk-batch acks; **hold the connection for 3 minutes** without a disconnect |
| **Chat receive** | `/say`, `/tellraw` (colours, formatting, hover, click, translation keys, nesting), `/msg`; decoded components asserted exactly |
| **Chat send** | Chat and commands, unsigned where allowed |
| **Signing** | Signed chat and signed commands, chat sessions, message chains |
| **Acknowledgements** | Last-seen tracking, ack offsets and bitsets |
| **Transferring** | `/transfer` to a second server (1.20.5+), cookies |
| **Proxies** | Everything above through Velocity, plus **server switching** (re-configuration on 1.20.2+, respawn-based switches earlier) |

Capabilities are gated by **protocol number**, never version string, using the single shared table in MVMCC-Core's `protocol-data/capabilities.json`.

---

## Proving chat signing hermetically

The server verifies signatures against Mojang's keys, so CI replaces Mojang.

- **`mock-services/`** is a small HTTP server that:
  - serves `/publickeys` containing **our own** RSA keys
  - issues player certificates signed by our key
  - answers session `join` / `hasJoined`
  - serves profiles minimally
- **Servers point at it** via authlib's JVM system properties: `minecraft.api.auth.host`, `minecraft.api.account.host`, `minecraft.api.session.host`, `minecraft.api.services.host`. Verify the names against the authlib version in each jar; the fallback is **authlib-injector** (a java agent).
- The servers run with `online-mode=true` and `enforce-secure-profile=true`. **Signature verification is real**; only the trust root is ours.

### Signing proof table

Clients A and B are on the same server.

| Test | Pass condition |
|---|---|
| A sends signed chat | B receives it **and independently verifies the signature** with A's session key; the server log line has **no** `[Not Secure]` tag |
| A sends a signed command (`/msg B ...`) | Accepted; B receives a validly signed message |
| A corrupts a signature | Server **rejects** the message (26.3 disables chat for that player instead of kicking); no `[Not Secure]` broadcast |
| Wrong ack offset or last-seen bitset | **Kicked** |
| Message index out of order | **Kicked** |
| A never acks | **Kicked** once the pending limit is reached |
| Unsigned chat on an enforce-secure server | **Rejected** |

---

## Server matrix

| Target | Setup |
|---|---|
| **Vanilla** | Official server jar from piston-meta |
| **Paper** | Paper build for the MC version (via the PaperMC API) |
| **Fabric** | Fabric Loader + Fabric API |
| **Velocity → Paper** | Velocity (modern forwarding) → 2 Paper backends (Paper's built-in Velocity support) |
| **Velocity → Fabric** | Velocity (modern forwarding) → 2 Fabric backends with **FabricProxy-Lite** |

### Velocity specifics
- Velocity authenticates against **mock-services** via `-Dmojang.sessionserver=<mock>/session/verify`.
- A fresh forwarding secret is generated per run and written to both Velocity and the backend config. A mismatch looks like a generic login failure.
- Paper backends: `online-mode=false` with `proxies.velocity.online-mode: true`. FabricProxy-Lite config is flat, with `hackMessageChain = false`.

### Upstream lag (later)
Paper, Fabric API, FabricProxy-Lite and Velocity trail new vanilla releases. Eventually those cells get a **`pending-upstream`** status (not failed). Vanilla support doesn't wait on them.

---

## Standard scenario

Every step is gated by capability and records evidence.

1. **Query:** status ping, legacy ping, UDP query.
2. **Join:** clients A and B log in through mock auth with preset client settings.
3. **Configure:** complete configuration; accept a forced resource pack.
4. **Receive:** over RCON, `/say`, `/tellraw` (component torture test) and `/msg`. Assert the decoded components exactly.
5. **Send + sign + ack:** the signing proof table above.
6. **Transfer:** `/transfer` A to server B; reconnect with transfer intent; cookie round-trip.
7. **Proxy (proxy targets only):** `/server` switch away and back; chat and signing still work after each switch.
8. **Soak:** 3 minutes connected; keepalives answered on time; zero disconnects.
9. **Negative tests:** each on a fresh connection; record the kick reasons.
10. **Teardown:** stop servers cleanly, collect logs, results and captured frames.

---

## Testing the harness itself

The harness can only fail you through **false passes**, so it's built to make them impossible.

1. **Mutation canaries:** a CI job runs Core with deliberately broken behaviour, using fault-injection flags in `mvmcc-headless conformance`:
   - swapped packet IDs
   - a corrupted signature
   - a wrong ack offset
   - a skipped keepalive
   - a wrong VarInt

   Each mutation **must** fail its targeted test. **If any mutation passes, the harness is broken.**
2. **No evidence means no pass:** a capability is `proven` only if every step recorded evidence (frame sequence numbers, decoded values, log lines). Skipped, timed-out or missing steps count as **failures**.
3. **Exact kick reasons:** negative tests must match the specific reason; "disconnected" isn't enough.
4. **Server-side cross-checks:** use RCON `/list`, the server log `[Not Secure]` markers, and join/leave/transfer log lines. These are independent of what Core reports.

---

## Workflows

The workflows live in the parent repo (`mvmcc/.github/workflows`).

| Workflow | Runs |
|---|---|
| `vanilla.yml` | The proof matrix and mutation canaries, started by hand |
| `nightly.yml` | Re-runs only the targets whose upstream jars changed, started by hand |
| `alert.yml` | Fails on purpose, so GitHub emails what the update pipeline found |

New releases are handled by `npm run update` (`runner/update.ts`): it polls Mojang's version manifest, generates the data, runs the checks and commits the result, or opens an issue saying what differs.

### Java runtime per version
Read `javaVersion.majorVersion` from each version's JSON (roughly: ≤1.16.5 → 8, 1.17 → 16, 1.18-1.20.4 → 17, 1.20.5-1.21.x → 21, 26.1+ → 25).

---

## Outputs

```
results/<protocol>/<target>/
  results.json        pass / fail / n/a / pending-upstream per capability, with evidence
  frames/             captured frames (after decryption and decompression), used as Core fixtures
matrix.json           nightly decision: which targets ran and why
```

Publishing `matrix.json` to GitHub Pages, and Core reading it to declare supported protocols, is for later.

---

## Repo layout

TypeScript on **Node 22+** with `--experimental-strip-types` (orchestration only; Core is the protocol client).

```
runner/         one entry per target: vanilla, online, transfer, paper, fabric, velocity,
                velocity-fabric, canaries, account (local only), datagen, watch, upstreams
servers/        launch helpers per server type, FabricProxy-Lite config
mock-services/  fake Mojang auth/session/services/certificates
mock-transfer/  pure-TS transfer target
lib/            authlib discovery, RCON, status, events
```

---

## Gotchas

- **Submodules in Actions:** use `actions/checkout` with `submodules: true`, and **HTTPS** submodule URLs (SSH host aliases don't resolve on runners).
- **EULA:** the CI sets `eula=true` for automated test servers. Never redistribute jars.
- **RCON readiness:** wait for the "Done" log line and a successful RCON auth before driving scenarios.
- **Key everything by protocol number**, never by version string.
- **Kick reasons** are text components (sometimes translation keys); record both the raw and resolved forms.
- **Mock identities per job:** use fixed but unique UUIDs and names per parallel job, so logs and frames never collide.

---

## Decisions

- **Oldest version to prove:** 1.8.9.
- **Proxies:** Velocity.
- **Runner type:** GitHub-hosted, since everything is hermetic. Self-hosted only if the nightly matrix gets too slow.
- **Snapshots:** not a supported target, so no snapshot results to retain.

## License

MIT
