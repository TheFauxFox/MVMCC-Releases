// Protocols 47 to 763 with real headless clients typed at like a user would, against vanilla 1.8.9
// (`vanilla`) or Paper 1.8.8 (`paper`). A second argument picks another vanilla release of
// 1.9 to 1.20.1 (`vanilla 1.12.2`). Three servers:
//   chat  join, player list, chat, whispers, commands, completion, falling, death and
//         respawn, kicks, and the login-elsewhere kick that must not be retried
//   idle  player-idle-timeout=1 and a resource pack: a client that runs a command now and
//         then stays, one that does nothing must be kicked (so the check can fail)
//   online  online mode against mock-services: encrypted join and chat; a client that
//         isn't signed in, or signs in somewhere else, must not get in
// Paper adds a fourth: Velocity (online) in front of two backends with legacy forwarding.
// Evidence is the server's own log wherever it has one.
import { spawn, type ChildProcess } from "node:child_process";
import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { velocityJvm } from "../lib/auth-jvm.ts";
import { completeLines } from "../lib/events.ts";
import { profileId, startMock, type MockServices } from "../mock-services/server.ts";
import { mockHosts, pointAtMock, trustMock } from "../servers/legacy-auth.ts";
import { FAMILY } from "../servers/legacy-versions.ts";
import { MODERN, TABLED } from "../servers/modern-versions.ts";
import { PAPER_1_8_8, ensurePaperPatched } from "../servers/paper.ts";
import { waitForStatus } from "../lib/status.ts";
import { fetchJar, freePort, javaMajor, launch, prepareRun, stopServer, waitUntilDone } from "../servers/vanilla.ts";
import { ensureVelocityJar } from "../servers/velocity.ts";
import { buildHeadless } from "../lib/headless.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
const bin = path.join(core, "target", "debug", process.platform === "win32" ? "mvmcc-headless.exe" : "mvmcc-headless");
const password = "mvmcc-ci";
const paper = process.argv[2] === "paper";
const wanted = process.argv[3];
const family = [...FAMILY, ...TABLED, ...MODERN].find((entry) => entry.version === wanted);
if (wanted && (!family || paper)) {
  throw new Error(`not a vanilla release this script knows: ${wanted}`);
}
const PROTOCOL = family?.protocol ?? 47;
/** From 1.13 commands, selectors and completion changed. */
const FLATTENED = PROTOCOL >= 393;
/** From 1.16 authlib takes its addresses as properties; before, the jar is patched. */
const AUTH_PROPERTIES = PROTOCOL >= 735;
/** From 1.19 chat is signed, so online mode is run enforcing it. */
const SIGNED = PROTOCOL >= 759;
/** From 1.20.2: the configuration phase, and newer server settings. */
const CONFIGURED = PROTOCOL >= 764;
/** The longest line the server reads: 100 before 1.11. */
const MAX_CHAT = PROTOCOL < 315 ? 100 : 256;

const JAR = family ?? {
  version: "1.8.9",
  sha1: "b58b2ceb36e01bcd8dbf49c8fb66c55a9f0676cd",
  url: "https://launcher.mojang.com/v1/objects/b58b2ceb36e01bcd8dbf49c8fb66c55a9f0676cd/server.jar",
};
/** Mojang ships these for Java 8; it runs on the Java the rest of the matrix uses. */
const JAVA = 25;

interface Event {
  kind: string;
  names?: string[];
  sidebar?: { title: string; lines: { text: string; score: string | null }[] } | null;
  bars?: { title: string; health: number; color: string }[];
}

const checks: { name: string; pass: boolean; evidence?: string[] }[] = [];

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** A child process whose output is kept line by line and can be waited on. */
class Proc {
  readonly lines: string[] = [];
  readonly child: ChildProcess;

  constructor(child: ChildProcess) {
    this.child = child;
    for (const stream of [child.stdout, child.stderr]) {
      let partial = "";
      stream?.on("data", (chunk: Buffer) => {
        const parts = (partial + chunk.toString("utf8")).split(/\r?\n/);
        partial = parts.pop() ?? "";
        this.lines.push(...parts);
      });
    }
  }

  type(line: string): void {
    this.child.stdin?.write(`${line}\n`);
  }

  mark(): number {
    return this.lines.length;
  }

  async wait(pattern: RegExp, timeoutMs = 20_000, after = 0): Promise<string | null> {
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      const found = this.lines.slice(after).find((line) => pattern.test(line));
      if (found !== undefined) return found;
      if (Date.now() > deadline) return null;
      await sleep(50);
    }
  }
}

function check(name: string, pass: unknown, from?: Proc): void {
  const ok = Boolean(pass);
  checks.push({ name, pass: ok, evidence: ok ? undefined : from?.lines.slice(-12) });
  console.log(`${ok ? "pass" : "FAIL"} ${name}`);
}

/** The server console's line for a join. Paper doesn't print "joined the game" there. */
const joined = (name: string) => new RegExp(`(${name})(.* logged in with entity id| joined the game)`);

type Client = Proc & { events: string };

let clientCount = 0;

async function startClient(port: number, dir: string, name: string, ...extra: string[]): Promise<Client> {
  const events = path.join(dir, `${name}-${clientCount++}.jsonl`);
  await writeFile(events, "");
  const child = spawn(bin, ["--server", `127.0.0.1:${port}`, "--name", name, "--log", events, ...extra], {
    stdio: ["pipe", "pipe", "pipe"],
  });
  return Object.assign(new Proc(child), { events });
}

class Server extends Proc {
  readonly port: number;
  readonly dir: string;
  private readonly clients: Client[] = [];

  private constructor(child: ChildProcess, port: number, dir: string) {
    super(child);
    this.port = port;
    this.dir = dir;
  }

  static async start(
    jar: string,
    name: string,
    extra: Record<string, string>,
    configure?: () => Promise<void>,
    jvm: string[] = [],
  ): Promise<Server> {
    const dir = path.join(root, "work", name);
    await rm(dir, { recursive: true, force: true });
    const port = await freePort();
    await prepareRun(dir, port, await freePort(), password, {
      // Newer servers know these by name only; prepareRun already asks for peaceful.
      ...(CONFIGURED ? { "level-type": "minecraft:flat" } : { "level-type": "FLAT", difficulty: "0" }),
      // On Linux 1.8 would use its 2014 native socket library, which predates this Java.
      "use-native-transport": "false",
      ...extra,
    });
    if (paper) {
      // Our reconnect tests come back faster than Bukkit's default throttle allows.
      await writeFile(path.join(dir, "bukkit.yml"), "settings:\n  connection-throttle: -1\n");
    }
    await configure?.();
    const child = launch(jar, dir, jvm);
    const server = new Server(child, port, dir);
    try {
      await waitUntilDone(child, 120_000);
      await waitForStatus(port, 20_000, PROTOCOL);
    } catch (err) {
      await server.stop();
      const why = err instanceof Error ? err.message : String(err);
      throw new Error(`${why}\n${server.lines.slice(-30).join("\n")}`);
    }
    return server;
  }

  async client(name: string, ...extra: string[]): Promise<Client> {
    const client = await startClient(this.port, this.dir, name, ...extra);
    this.clients.push(client);
    return client;
  }

  /** The player's height, from the server's reply to a teleport to where they are. */
  async height(name: string): Promise<number> {
    const mark = this.mark();
    this.teleport(name, "~ ~ ~");
    const line = await this.wait(new RegExp(`Teleported ${name} to`), 10_000, mark);
    const numbers = line?.split(" to ")[1]?.match(/-?\d+\.\d+/g);
    return numbers ? Number(numbers[1]) : NaN;
  }

  /** Relative to the player, which the console has to be told from 1.13. */
  teleport(name: string, to: string): void {
    this.type(FLATTENED ? `execute at ${name} run tp ${name} ${to}` : `tp ${name} ${to}`);
  }

  async stop(): Promise<void> {
    for (const client of this.clients) client.child.kill();
    await stopServer(this.child);
  }
}

async function chatChecks(server: Server): Promise<void> {
  const me = await server.client("Mvmcc");
  check("join", (await server.wait(joined("Mvmcc"))) && (await me.wait(/status: play/)), me);
  me.type("hello from an older version");
  check("chat reaches the server", await server.wait(/<Mvmcc> hello from an older version/), server);
  check("chat comes back", await me.wait(/^<Mvmcc> hello from an older version$/), me);

  const alex = await server.client("Alex");
  check("second player announced", await me.wait(/^Alex joined the game$/), me);
  await sleep(1000);
  const lists = completeLines<Event>(await readFile(me.events, "utf8")).filter((e) => e.kind === "players");
  check("player list has both", lists.at(-1)?.names?.sort().join() === "Alex,Mvmcc", me);
  alex.type("hi Mvmcc");
  check("another player's chat", await me.wait(/^<Alex> hi Mvmcc$/), me);
  server.type("say server speaking");
  check("/say", await me.wait(/^\[Server\] server speaking$/), me);
  alex.type("/tell Mvmcc psst");
  check("incoming whisper", await me.wait(/^Alex whispers to you: psst/), me);
  check("outgoing whisper", await alex.wait(/^You whisper to Mvmcc: psst/), alex);
  me.type("/me waves");
  // 1.19 logs an emote as if it were said.
  const logged = PROTOCOL === 759 ? /<Mvmcc> waves/ : /\* Mvmcc waves/;
  check("command runs", (await server.wait(logged)) && (await me.wait(/^\* Mvmcc waves$/)), server);
  me.type("/nosuchcommand");
  const unknown = FLATTENED ? /Unknown (or incomplete )?command/ : paper ? /Unknown command\. Type "\/help"/ : /Unknown command\. Try \/help/;
  check("unknown command reply", await me.wait(unknown), me);
  me.type("x".repeat(MAX_CHAT + 50));
  check("too long a line is kept back", await me.wait(new RegExp(`Not sent: this server takes at most ${MAX_CHAT} `)), me);
  me.type("bad§cchars still fine");
  check("the formatting sign is stripped", await server.wait(/<Mvmcc> badcchars still fine/), server);
  // From 1.13 the server completes commands only, and says which part to replace.
  me.type(FLATTENED ? "?/tell Al" : "?Al");
  check("tab completion", await me.wait(FLATTENED ? /suggestions for 6\.\.8: .*Alex/ : /suggestions for 0\.\.2: .*Alex/), me);

  // Put in the air, we must fall back and not be kicked for flying (after 4 s).
  const ground = await server.height("Mvmcc");
  server.teleport("Mvmcc", "~ ~15 ~");
  await sleep(10_000);
  const landed = await server.height("Mvmcc");
  check("falls back to the ground", Math.abs(landed - ground) < 0.1, server);
  check("not kicked for flying", !(await server.wait(/Mvmcc lost connection/, 500)), server);

  await sleep(30_000);
  me.type("still here after keepalives");
  check("stays connected", await server.wait(/<Mvmcc> still here after keepalives/), me);

  let mark = me.mark();
  server.type("kill Mvmcc");
  check("death", await me.wait(/^died/, 10_000, mark), me);
  me.type("can I talk while dead");
  check("chat is held while dead", await me.wait(/You are dead/, 10_000, mark), me);
  me.type("!respawn");
  check("respawn", await me.wait(/^respawned/, 10_000, mark), me);
  await sleep(3000);
  me.type("alive again");
  check("chats after respawning", await server.wait(/<Mvmcc> alive again/), me);
  server.type(`gamemode ${FLATTENED ? "spectator" : 3} Mvmcc`);
  await sleep(5000);
  server.type(`gamemode ${FLATTENED ? "survival" : 0} Mvmcc`);
  await sleep(8000);
  check("survives spectator and back", !(await server.wait(/Mvmcc lost connection/, 500)), server);

  await server.client("Mvmcc");
  check("a second login kicks the first", await me.wait(/kicked: You logged in from another location/), me);
  check("and is not retried", !(await me.wait(/reconnect in/, 4000)), me);

  mark = alex.mark();
  server.type("kick Alex breaking a rule");
  check("kick reason", await alex.wait(/kicked: .*breaking a rule/, 10_000, mark), alex);
  check("other kicks are retried", await alex.wait(/status: play/, 20_000, mark), alex);
}

/** Waits until the client's latest event of this kind satisfies `ok`. */
async function latest(me: Client, kind: string, ok: (event: Event) => boolean, timeoutMs = 10_000): Promise<Event | null> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const events = completeLines<Event>(await readFile(me.events, "utf8")).filter((e) => e.kind === kind);
    const last = events.at(-1);
    if (last && ok(last)) return last;
    if (Date.now() > deadline) return null;
    await sleep(100);
  }
}

const lineTexts = (event: Event | null) => event?.sidebar?.lines.map((l) => (l.score === null ? l.text : `${l.text}: ${l.score}`)).join("|");

/** The scoreboard sidebar (title, sorting, a team's prefix, removal) and, from 1.13, a boss bar. */
async function boardChecks(server: Server): Promise<void> {
  const me = await server.client("Mvmcc");
  check("board: join", (await server.wait(joined("Mvmcc"))) && (await me.wait(/status: play/)), me);
  const title = FLATTENED ? '{"text":"Board"}' : "Board";
  const teamPrefix = FLATTENED ? ["team modify t1 prefix {\"text\":\"T-\"}"] : ["scoreboard teams option t1 prefix T-"];
  // Settings other than the defaults, which have their own shapes on the wire.
  const teamSettings = FLATTENED
    ? ["team modify t1 suffix {\"text\":\"+\"}", "team modify t1 nametagVisibility never", "team modify t1 collisionRule never", "team modify t1 color red"]
    : [];
  const teamed = FLATTENED ? "T-Alpha+" : "T-Alpha";
  for (const command of [
    `scoreboard objectives add board dummy ${title}`,
    "scoreboard objectives setdisplay sidebar board",
    "scoreboard players set Alpha board 5",
    "scoreboard players set Beta board 9",
    FLATTENED ? "team add t1" : "scoreboard teams add t1",
    ...teamPrefix,
    ...teamSettings,
    FLATTENED ? "team join t1 Alpha" : "scoreboard teams join t1 Alpha",
  ]) {
    server.type(command);
  }
  const shown = await latest(me, "sidebar", (e) => lineTexts(e) === `Beta: 9|${teamed}: 5`);
  check("sidebar: title, sorted lines and a team's prefix and suffix", shown?.sidebar?.title === "Board" && lineTexts(shown) === `Beta: 9|${teamed}: 5`, me);
  if (PROTOCOL >= 765) {
    server.type("scoreboard objectives modify board numberformat blank");
    const blank = await latest(me, "sidebar", (e) => lineTexts(e) === `Beta|${teamed}`);
    check("sidebar: blank number format hides the scores", lineTexts(blank) === `Beta|${teamed}`, me);
  }
  server.type("scoreboard players reset Alpha board");
  const reset = await latest(me, "sidebar", (e) => e.sidebar?.lines.length === 1);
  check("sidebar: a reset score leaves", reset?.sidebar?.lines.length === 1, me);
  server.type("scoreboard objectives setdisplay sidebar");
  const cleared = await latest(me, "sidebar", (e) => e.sidebar === null);
  check("sidebar: clearing the slot removes it", cleared?.sidebar === null, me);

  if (FLATTENED) {
    server.type('bossbar add mvmcc:b {"text":"Boss"}');
    server.type("bossbar set mvmcc:b players Mvmcc");
    server.type("bossbar set mvmcc:b color red");
    server.type("bossbar set mvmcc:b value 50");
    const bar = await latest(me, "bossbars", (e) => e.bars?.[0]?.health === 0.5 && e.bars[0].color === "Red");
    check("boss bar: title, colour and health", bar?.bars?.[0]?.title === "Boss", me);
    server.type("bossbar remove mvmcc:b");
    const gone = await latest(me, "bossbars", (e) => e.bars?.length === 0);
    check("boss bar: removed", gone?.bars?.length === 0, me);
  }
}

async function idleChecks(server: Server): Promise<void> {
  const capture = path.join(server.dir, "capture");
  const busy = await server.client("Busy", "--capture", capture);
  check("busy client joins", await busy.wait(/status: play/), busy);
  const running = setInterval(() => busy.type("/list"), 20_000);
  try {
    const idle = await server.client("Idle");
    check("idle client is kicked (canary)", await idle.wait(/kicked: You have been idle/, 120_000), idle);
    await sleep(30_000);
  } finally {
    clearInterval(running);
  }
  busy.type("active well past the timeout");
  check("a command keeps the client on", await server.wait(/<Busy> active well past the timeout/), busy);
  check("resource pack taken without a kick", !(await busy.wait(/kicked/, 500)), busy);
}

async function onlineChecks(server: Server, mock: MockServices, elsewhere: MockServices): Promise<void> {
  const me = await server.client("Mvmcc", "--services", mock.origin);
  check("online join", (await server.wait(joined("Mvmcc"))) && (await me.wait(/status: play/)), me);
  const id = profileId("Mvmcc").replace(/^(.{8})(.{4})(.{4})(.{4})/, "$1-$2-$3-$4-");
  check("the server verified us", await server.wait(new RegExp(`UUID of player Mvmcc is ${id}`)), server);
  check("through the mock", mock.verifies.some((v) => v.username === "Mvmcc" && v.found), server);
  me.type("hello under encryption");
  check("encrypted chat reaches the server", await server.wait(/<Mvmcc> hello under encryption/), server);
  check("and comes back", await me.wait(/^<Mvmcc> hello under encryption$/), me);
  const alex = await server.client("Alex", "--services", mock.origin);
  await alex.wait(/status: play/);
  alex.type("hi from a second account");
  check("another account's chat", await me.wait(/^<Alex> hi from a second account$/), me);
  // Long enough to be compressed (the default threshold is 256 bytes).
  const long = "compressed ".repeat(40).trim();
  // 1.19.2 and the newer servers can't send a `/say` longer than a chat message.
  server.type(PROTOCOL === 760 || CONFIGURED ? `tellraw @a {"text":"${long}"}` : `say ${long}`);
  check("compressed and encrypted", await me.wait(/(compressed ){30}/), me);
  if (SIGNED) {
    // The server enforces secure chat, so these only run if their signatures hold.
    alex.type("/msg Mvmcc signed whisper");
    check("a signed whisper", await me.wait(/^Alex whispers to you: signed whisper/), alex);
    me.type("/me signs");
    check("a signed /me", await me.wait(/^\* Mvmcc signs$/), me);
    check("the server verified every line", !(await server.wait(/\[Not Secure\] (<|\* )|invalid signature|unsigned command/i, 1000)), server);
  }

  // 1.19 enforcing secure chat turns away a bad or missing key before it asks anything else.
  const badKey = /kicked: Invalid signature for profile public key/;
  const guest = await server.client("Guest");
  check("not signed in is refused", await guest.wait(PROTOCOL === 759 ? badKey : /error \(Auth\): this server is in online mode/), guest);
  const stray = await server.client("Stray", "--services", elsewhere.origin);
  check("signed in elsewhere is kicked (canary)", await stray.wait(PROTOCOL === 759 ? badKey : /kicked: Failed to verify username/), stray);
  check("neither got in", !(await server.wait(joined("Guest|Stray"), 1000)), server);
}

const VELOCITY_TOML = (port: number, lobby: number, survival: number) => `config-version = "2.9"
bind = "127.0.0.1:${port}"
online-mode = true
force-key-authentication = false
player-info-forwarding-mode = "legacy"
kick-existing-players = false

[servers]
lobby = "127.0.0.1:${lobby}"
survival = "127.0.0.1:${survival}"
try = ["lobby"]

[forced-hosts]

[advanced]
login-ratelimit = 0
failover-on-unexpected-server-disconnect = true
`;

async function proxyChecks(jar: string, mock: MockServices): Promise<void> {
  const work = path.join(root, "work", "proxy-47");
  await rm(work, { recursive: true, force: true });
  const proxyDir = path.join(work, "proxy");
  await mkdir(proxyDir, { recursive: true });
  const backends: Server[] = [];
  let proxy: Proc | null = null;
  let me: Client | null = null;
  try {
    for (const name of ["lobby", "survival"]) {
      const dir = path.join(root, "work", `proxy-47-${name}`);
      // Spigot takes the player's identity from the proxy only when told to.
      const server = await Server.start(jar, `proxy-47-${name}`, {}, async () => {
        await writeFile(path.join(dir, "spigot.yml"), "settings:\n  bungeecord: true\n");
      });
      backends.push(server);
    }
    const [lobby, survival] = backends as [Server, Server];
    const port = await freePort();
    await writeFile(path.join(proxyDir, "velocity.toml"), VELOCITY_TOML(port, lobby.port, survival.port));
    await writeFile(path.join(proxyDir, "forwarding.secret"), "unused-by-legacy-forwarding");
    proxy = new Proc(launch(await ensureVelocityJar(path.join(root, ".cache")), proxyDir, velocityJvm(mock.origin)));
    if (!(await proxy.wait(/Listening on/, 60_000))) {
      throw new Error(`velocity did not start\n${proxy.lines.slice(-30).join("\n")}`);
    }

    // The proxy answers the status ping with the asker's own protocol, so left to
    // itself the client would speak 26.3 to a 1.8 server. The version has to be chosen.
    const auto = await startClient(port, work, "Auto", "--services", mock.origin);
    check("left on automatic it is refused", await auto.wait(/kicked: .*Outdated server/, 30_000), auto);
    auto.child.kill();

    me = await startClient(port, work, "Mvmcc", "--services", mock.origin, "--protocol", "47");
    check("joins through the proxy", await lobby.wait(joined("Mvmcc"), 30_000), me);
    const id = profileId("Mvmcc").replace(/^(.{8})(.{4})(.{4})(.{4})/, "$1-$2-$3-$4-");
    check("the backend got our identity", await lobby.wait(new RegExp(`UUID of player Mvmcc is ${id}`)), lobby);
    me.type("hello lobby");
    check("chat on the first server", await lobby.wait(/<Mvmcc> hello lobby/), me);

    me.type("/server survival");
    check("switches server", await survival.wait(joined("Mvmcc"), 30_000), me);
    await sleep(3000);
    me.type("hello survival");
    check("chat after the switch", await survival.wait(/<Mvmcc> hello survival/), me);
    check("and comes back", await me.wait(/^<Mvmcc> hello survival$/), me);

    const mark = lobby.mark();
    survival.type("kick Mvmcc proxy-kick");
    check("a backend kick moves us to the lobby", await lobby.wait(joined("Mvmcc"), 30_000, mark), me);
    await sleep(3000);
    me.type("back in the lobby");
    check("chat after the kick", await lobby.wait(/<Mvmcc> back in the lobby/), me);
    await sleep(30_000);
    me.type("still here behind the proxy");
    check("stays connected through the proxy", await lobby.wait(/<Mvmcc> still here behind the proxy/), me);
  } finally {
    me?.child.kill();
    proxy?.type("shutdown");
    for (const server of backends) await server.stop();
    proxy?.child.kill();
  }
}

async function ensureJar(): Promise<string> {
  // This release's pin, passed straight in: `servers/vanilla.ts` is imported above, so its
  // `VANILLA` (read from the environment at load) is already the newest release.
  return fetchJar(path.join(root, ".cache"), JAR);
}

async function main(): Promise<void> {
  const java = await javaMajor();
  if (java !== JAVA) {
    throw new Error(`Java ${JAVA} is required, found ${java}`);
  }
  await buildHeadless();
  const jar = paper ? await ensurePaperPatched(path.join(root, ".cache")) : await ensureJar();
  let error: string | null = null;
  const phases: [string, Record<string, string>, (server: Server) => Promise<void>][] = [
    [`chat-${PROTOCOL}`, {}, chatChecks],
    [`board-${PROTOCOL}`, {}, boardChecks],
    [
      `idle-${PROTOCOL}`,
      {
        "player-idle-timeout": "1",
        "resource-pack": "http://127.0.0.1:1/pack.zip",
        "resource-pack-sha1": "0123456789012345678901234567890123456789",
      },
      idleChecks,
    ],
  ];
  const mock = await startMock();
  const elsewhere = await startMock();
  const patched = path.join(root, "work", `${paper ? "paper" : "vanilla"}-${PROTOCOL}-mock.jar`);
  await mkdir(path.dirname(patched), { recursive: true });
  const authJvm = AUTH_PROPERTIES ? mockHosts(mock.origin) : [];
  // 1.19 to 1.19.4 have the signing key built in.
  const keyBuiltIn = SIGNED && PROTOCOL < 763;
  if (!AUTH_PROPERTIES) {
    await pointAtMock(jar, patched, `${mock.origin}/session/verify`);
  } else if (keyBuiltIn) {
    await trustMock(jar, patched, mock.certificateKey);
  }
  const online = { "online-mode": "true", "enforce-secure-profile": String(SIGNED) };
  phases.push([`online-${PROTOCOL}`, online, (server) => onlineChecks(server, mock, elsewhere)]);
  for (const [name, properties, run] of phases) {
    let server: Server | null = null;
    try {
      const online = properties["online-mode"] === "true";
      const runs = online && (!AUTH_PROPERTIES || keyBuiltIn) ? patched : jar;
      server = await Server.start(runs, name, properties, undefined, online ? authJvm : []);
      await run(server);
    } catch (err) {
      // The first failure is the informative one.
      error ??= err instanceof Error ? err.message : String(err);
    } finally {
      await server?.stop();
    }
  }

  if (paper) {
    try {
      await proxyChecks(jar, mock);
    } catch (err) {
      error ??= err instanceof Error ? err.message : String(err);
    }
  }

  await mock.close();
  await elsewhere.close();
  const pass = error === null && checks.length > 0 && checks.every((c) => c.pass);
  const flavor = paper ? "paper" : "vanilla";
  const target = `${flavor}-${family ? family.version : "1.8"}`;
  const version = paper ? PAPER_1_8_8.version : JAR.version;
  const out = { protocol: PROTOCOL, version, target, pass, error, checks };
  const outDir = path.join(root, "results", String(PROTOCOL), flavor);
  await mkdir(outDir, { recursive: true });
  await writeFile(path.join(outDir, "results.json"), `${JSON.stringify(out, null, 2)}\n`);
  console.log(`${target} pass=${pass} ${checks.filter((c) => c.pass).length}/${checks.length}`);
  if (!pass) {
    console.log(JSON.stringify(out, null, 2));
    process.exitCode = 1;
  }
}

// A run takes about four minutes. Exiting also ends the servers and clients we started.
setTimeout(() => {
  console.error("timed out after 12 minutes");
  process.exit(124);
}, 12 * 60_000).unref();

main().catch((err: unknown) => {
  console.error(err);
  // Not just exitCode: whatever was already listening would keep us running.
  process.exit(1);
});
