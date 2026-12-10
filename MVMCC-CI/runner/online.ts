import { spawn, type ChildProcess } from "node:child_process";
import { mkdir, readdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { waitForStatus } from "../lib/status.ts";
import { startMock } from "../mock-services/server.ts";
import {
  VANILLA,
  ensureJar,
  freePort,
  javaMajor,
  launch,
  prepareRun,
  stopServer,
  waitUntilDone,
} from "../servers/vanilla.ts";
import { completeLines } from "../lib/events.ts";
import { verifyWitnessed, type Witnessed } from "../lib/signatures.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
const password = "mvmcc-ci";
const name = "Mvmcc";
const witness = "Witness";
// What Mvmcc sends and Witness must be able to verify, in message-chain order.
const witnessedChat = "two witness hello";
const witnessedWhisper = "two witness whisper";
// Whispers to ourselves in the "acks" run. A server waits on at most 4096 signed
// messages; it counts a self-whisper's two copies once, as they share a signature
// (so a client that counted both would acknowledge too many and be kicked).
const whispers = 4200;
// Sent without waiting in between: within the client's command and event queues.
const batch = 20;

interface Step {
  step: number;
  action: string;
  pass: boolean;
  evidence: { decoded?: string } | null;
}

async function main(): Promise<void> {
  const java = await javaMajor();
  if (java !== VANILLA.java) {
    throw new Error(`Java ${VANILLA.java} is required, found ${java}`);
  }
  await buildHeadless();
  const mock = await startMock();
  const jar = await ensureJar(path.join(root, ".cache"));
  const gamePort = await freePort();
  const rconPort = await freePort();
  const queryPort = await freePort();
  const work = path.join(root, "work", `online-${VANILLA.protocol}`);
  await prepareRun(work, gamePort, rconPort, password, {
    "online-mode": "true",
    "enforce-secure-profile": "true",
    "enable-query": "true",
    "query.port": String(queryPort),
    // A forced pack: every join here has to get past it. Nothing listens at the URL,
    // as the client reports it loaded without fetching it.
    "require-resource-pack": "true",
    "resource-pack": "http://127.0.0.1:1/mvmcc-ci.zip",
  });
  const server = launch(jar, work, [`-Dminecraft.api.discovery.host=${mock.discoveryUrl}`]);
  let steps: Step[] = [];
  let clientLog = "";
  let error: string | null = null;
  const captureDir = path.join(work, "capture");
  const witnessDir = path.join(work, "capture-witness");
  let twoClientSteps: Step[] = [];
  let ackSteps: Step[] = [];
  let noAckSteps: Step[] = [];
  let declineSteps: Step[] = [];
  const scenarios: { name: string; steps: object[]; count: number; capture?: boolean }[] = [
    {
      name: "signed",
      count: 5,
      capture: true,
      steps: [
        { query: "status", protocol: VANILLA.protocol },
        { expect: "status", equals: "play", timeout_ms: 20_000 },
        // UDP query while we are online: we must be in its player list.
        { query: "udp", address: `127.0.0.1:${queryPort}` },
        { send: "online hello" },
        { expect: "chat", contains: "online hello", timeout_ms: 10_000 },
      ],
    },
    {
      // Lines the server would disconnect for: too long, or with the formatting sign.
      name: "limits",
      count: 5,
      steps: [
        { expect: "status", equals: "play", timeout_ms: 20_000 },
        { send: "x".repeat(300) },
        { expect: "chat", contains: "Not sent: this server takes at most 256 characters", timeout_ms: 10_000 },
        { send: "limits bad\u00a7cchars" },
        { expect: "chat", contains: "limits badcchars", timeout_ms: 10_000 },
      ],
    },
    {
      name: "unsigned",
      count: 5,
      steps: [
        { expect: "status", equals: "play", timeout_ms: 20_000 },
        { send: "online signed-then-unsigned" },
        { expect: "chat", contains: "online signed-then-unsigned", timeout_ms: 10_000 },
        { send: "online unsigned", signature: "unsigned" },
        { wait_ms: 1500 },
      ],
    },
    {
      name: "ack",
      count: 3,
      steps: [
        { expect: "status", equals: "play", timeout_ms: 20_000 },
        { send: "online ack", signature: "bad-ack" },
        { expect: "kick", contains: "validation", timeout_ms: 10_000 },
      ],
    },
    {
      // Commands with a message argument must be signed on a secure server. The
      // unsigned /me is the canary: the server refuses it and logs why.
      name: "command",
      count: 14,
      steps: [
        { expect: "status", equals: "play", timeout_ms: 20_000 },
        { send: "/me online unsigned me", signature: "unsigned" },
        { wait_ms: 1500 },
        { send: "/me online signed me" },
        { expect: "chat", contains: "online signed me", timeout_ms: 10_000 },
        { send: "/msg Mvmcc online signed whisper" },
        { expect: "chat", contains: "online signed whisper", timeout_ms: 10_000 },
        { send: "/list" },
        { expect: "chat", contains: "There are 1 of a max of 20 players online: Mvmcc", timeout_ms: 10_000 },
        // A command from clickable chat text was written by the server, so it must never
        // carry our signature: one with a message argument is held back for the user,
        // one without runs unsigned.
        { send: "/msg Mvmcc clicked whisper", signature: "click" },
        { expect: "held", equals: "/msg Mvmcc clicked whisper", timeout_ms: 5_000 },
        { expect_none: "chat", contains: "clicked whisper", for_ms: 2_000 },
        { send: "list", signature: "click" },
        { expect: "chat", contains: "There are 1 of a max of 20 players online: Mvmcc", timeout_ms: 10_000 },
      ],
    },
    {
      // Client settings: commands-only from login (our own chat is broadcast but not
      // sent back to us; system messages still are), then hidden live (the server
      // refuses our chat), then full again. The server applies client_information on
      // its main thread but reads chat visibility on the network thread, so a line sent
      // in the same instant may still see the old mode (hypothesis: one early run lost
      // the echo of "settings full"); each live change gets a moment to land.
      name: "settings",
      count: 14,
      steps: [
        { client_settings: { chat_mode: "commands_only", locale: "de_de", skin_parts: 64 } },
        { expect: "status", equals: "play", timeout_ms: 20_000 },
        { send: "settings commands-only" },
        { expect_none: "chat", contains: "settings commands-only", for_ms: 2_000 },
        { send: "/list" },
        { expect: "chat", contains: "There are 1 of a max of 20 players online: Mvmcc", timeout_ms: 10_000 },
        { client_settings: { chat_mode: "hidden" } },
        { wait_ms: 500 },
        { send: "settings hidden" },
        { expect: "chat", contains: "Chat disabled in client options", timeout_ms: 10_000 },
        { client_settings: { chat_mode: "full" } },
        { wait_ms: 500 },
        { send: "settings full" },
        { expect: "chat", contains: "settings full", timeout_ms: 10_000 },
      ],
    },
    {
      // A message signed with the wrong index in the chain. 26.3 does not kick: it
      // refuses it, breaks the chain (so a correct message is refused too) and says so.
      name: "index",
      count: 8,
      steps: [
        { expect: "status", equals: "play", timeout_ms: 20_000 },
        { send: "index in order" },
        { expect: "chat", contains: "index in order", timeout_ms: 10_000 },
        { send: "index skipped", signature: "skip-index" },
        { expect: "chat", contains: "Chat had an invalid signature", timeout_ms: 10_000 },
        { send: "index after" },
        { expect: "chat", contains: "Chat disabled due to broken chain", timeout_ms: 10_000 },
        // Still connected.
        { wait_ms: 1500 },
      ],
    },
    {
      name: "corrupt",
      count: 3,
      steps: [
        { expect: "status", equals: "play", timeout_ms: 20_000 },
        { send: "online corrupt", signature: "corrupt" },
        { wait_ms: 1500 },
      ],
    },
  ];
  // Starts one headless client on a scenario; `rows` waits for its steps.
  const start = async (label: string, player: string, clientSteps: object[], capture?: string, flags: string[] = []) => {
    const scenarioPath = path.join(work, `${label}.json`);
    const eventsPath = path.join(work, `${label}.jsonl`);
    const outPath = path.join(work, `${label}-out.json`);
    await writeFile(
      scenarioPath,
      JSON.stringify(
        { server: `127.0.0.1:${gamePort}`, name: player, services: mock.origin, steps: clientSteps },
        null,
        2,
      ),
    );
    await writeFile(eventsPath, "");
    const bin = path.join(core, "target", process.platform === "win32" ? "debug/mvmcc-headless.exe" : "debug/mvmcc-headless");
    const args = ["conformance", scenarioPath, "--out", outPath, "--events", eventsPath, ...flags];
    if (capture) {
      await rm(capture, { recursive: true, force: true });
      args.push("--capture", capture);
    }
    const headless = spawn(bin, args, {
      stdio: ["ignore", "pipe", "pipe"],
    });
    headless.stdout?.on("data", (chunk: Buffer) => {
      clientLog += chunk.toString("utf8");
    });
    headless.stderr?.on("data", (chunk: Buffer) => {
      clientLog += chunk.toString("utf8");
    });
    return {
      rows: async (count: number, timeoutMs = 40_000) =>
        (await readSteps(eventsPath, count, timeoutMs)).map((row) => ({ ...row, action: `${label}: ${row.action}` })),
      stop: async () => {
        if (headless.exitCode === null) {
          headless.kill();
        }
        await waitExit(headless, 5_000);
      },
    };
  };
  try {
    await waitUntilDone(server, 90_000);
    await waitForStatus(gamePort);
    for (const scenario of scenarios) {
      const client = await start(scenario.name, name, scenario.steps, scenario.capture ? captureDir : undefined);
      steps.push(...(await client.rows(scenario.count)));
      await client.stop();
    }
    // Two clients: Witness records its frames while Mvmcc chats and whispers to it.
    const listener = await start(
      "witness",
      witness,
      [
        { expect: "status", equals: "play", timeout_ms: 20_000 },
        { expect: "chat", contains: witnessedChat, timeout_ms: 30_000 },
        { expect: "chat", contains: `whispers to you: ${witnessedWhisper}`, timeout_ms: 10_000 },
      ],
      witnessDir,
    );
    try {
      // Mvmcc must not join before Witness is there to be whispered to.
      await listener.rows(1);
      const speaker = await start("speaker", name, [
        { expect: "status", equals: "play", timeout_ms: 20_000 },
        { send: witnessedChat },
        { expect: "chat", contains: witnessedChat, timeout_ms: 10_000 },
        { send: `/msg ${witness} ${witnessedWhisper}` },
        { expect: "chat", contains: witnessedWhisper, timeout_ms: 10_000 },
      ]);
      twoClientSteps = [...(await speaker.rows(5)), ...(await listener.rows(3))];
      await speaker.stop();
    } finally {
      await listener.stop();
    }
    // Receiving a lot of signed chat: the client has to acknowledge it as it goes.
    const flood = [
      { expect: "status", equals: "play", timeout_ms: 20_000 },
      // Time for the op below, which lifts the server's chat spam limit.
      { wait_ms: 3_000 },
      ...Array.from({ length: whispers / batch }, (_, b) => [
        ...Array.from({ length: batch }, (_, i) => ({ send: `/msg ${name} ack ${b * batch + i}` })),
        { expect: "chat", contains: `: ack ${(b + 1) * batch - 1}`, timeout_ms: 10_000 },
      ]).flat(),
      { send: "ack still here" },
      { expect: "chat", contains: "ack still here", timeout_ms: 10_000 },
    ];
    // Then the canary: the same with acknowledgements switched off must be kicked.
    for (const [label, flags] of [["acks", []], ["no-acks", ["--fault", "skipped-chat-ack"]]] as const) {
      const receiver = await start(label, name, flood, undefined, [...flags]);
      await receiver.rows(1);
      server.stdin?.write(`op ${name}
`);
      const rows = await receiver.rows(flood.length, 300_000);
      await receiver.stop();
      if (label === "acks") {
        ackSteps = rows;
      } else {
        noAckSteps = rows;
      }
    }
    // Canary for the forced pack: declining it must get us kicked.
    const decliner = await start(
      "decline",
      name,
      [{ expect: "kick", contains: "resource pack", timeout_ms: 20_000 }],
      undefined,
      ["--fault", "declined-resource-pack"],
    );
    declineSteps = await decliner.rows(1);
    await decliner.stop();
  } catch (err) {
    error = err instanceof Error ? err.message : String(err);
  } finally {
    await stopServer(server);
    await mock.close();
  }

  const log = await readFile(path.join(work, "logs", "latest.log"), "utf8").catch(() => "");
  const loggedIn = log.includes("logged in with entity id");
  const play =
    steps.filter((step) => step.action.endsWith("expect status") && step.pass && step.evidence?.decoded === "play")
      .length === scenarios.length;
  const verified = mock.verifies.some((row) => row.found);
  const chat = steps.find((step) => step.action === "signed: expect chat") ?? null;
  const kick = steps.find((step) => step.action === "ack: expect kick") ?? null;
  // Two refusals for a bad signature: the skipped index and the corrupted one.
  const rejected =
    log.split("Chat had an invalid signature").length - 1 === 2 && !log.includes("<Mvmcc> online corrupt");
  const indexSteps = steps.filter((step) => step.action.startsWith("index: "));
  const indexRejected =
    indexSteps.length === 8 &&
    indexSteps.every((step) => step.pass) &&
    log.includes("<Mvmcc> index in order") &&
    !log.includes("<Mvmcc> index skipped") &&
    !log.includes("<Mvmcc> index after");
  const unsignedRejected =
    log.includes("<Mvmcc> online signed-then-unsigned") &&
    !log.includes("<Mvmcc> online unsigned") &&
    log.includes("missing profile public key");
  // The server kicks the bad-ack client, but if the client was writing at that moment
  // the socket is reset and the disconnect packet is lost on the client side. The server
  // log names the same reason, so accept either view of the kick.
  const ackKicked = kick?.pass === true || log.includes("lost connection: Chat message validation failure");
  const ackRejected =
    ackKicked &&
    !log.includes("<Mvmcc> online ack") &&
    log.includes("Advanced last seen window by 7");
  const secure = !log.includes("[Not Secure]") && log.includes("<Mvmcc> online hello");
  // Signed commands: /me ran and was logged as verified (no [Not Secure]), /msg was
  // delivered, /list (nothing to sign) still went out unsigned and ran, and the
  // unsigned /me was refused for missing signatures.
  const commandStep = (text: string) =>
    steps.find((step) => step.action === "command: expect chat" && step.pass && String(step.evidence?.decoded ?? "").includes(text));
  const signedCommands =
    commandStep("online signed me") !== undefined &&
    commandStep("online signed whisper") !== undefined &&
    commandStep("There are 1 of a max of 20 players online: Mvmcc") !== undefined &&
    log.includes("* Mvmcc online signed me") &&
    !log.includes("* Mvmcc online unsigned me") &&
    log.includes("Received unsigned command packet from Mvmcc, but the command requires signable arguments");
  // The server must have broadcast the commands-only line (so its absence on our side
  // is the setting, not a lost message) and refused the hidden one.
  const settingsSteps = steps.filter((step) => step.action.startsWith("settings: "));
  const clientSettings =
    settingsSteps.length === 14 &&
    settingsSteps.every((step) => step.pass) &&
    log.includes("<Mvmcc> settings commands-only") &&
    !log.includes("<Mvmcc> settings hidden") &&
    log.includes("<Mvmcc> settings full");
  const capture = await checkCapture(captureDir);
  // Witness checks Mvmcc's certificate and signatures itself, from its own frames.
  const witnessed: Witnessed = await verifyWitnessed(witnessDir, name, mock.certificateKey, [
    witnessedChat,
    witnessedWhisper,
  ]);
  const twoClient =
    twoClientSteps.length === 8 && twoClientSteps.every((step) => step.pass) && witnessed.pass;
  // UDP query: vanilla's full stat, read while Mvmcc was online.
  const queryStep = steps.find((step) => step.action === "signed: query udp");
  const queried = (queryStep?.evidence ?? {}) as {
    version?: string;
    game_id?: string;
    players?: string[];
    players_online?: number;
    players_max?: number;
    host_port?: number;
  };
  const udpQuery =
    queryStep?.pass === true &&
    queried.version === VANILLA.version &&
    queried.game_id === "MINECRAFT" &&
    queried.players_online === 1 &&
    queried.players_max === 20 &&
    queried.host_port === gamePort &&
    JSON.stringify(queried.players) === JSON.stringify([name]) &&
    log.includes(`Query running on`);
  // Every whisper came back and we could still chat afterwards.
  const acked =
    ackSteps.length === whispers + whispers / batch + 4 &&
    ackSteps.every((step) => step.pass) &&
    log.includes("<Mvmcc> ack still here");
  // Exactly one kick for it, and only after the canary had been receiving for a while.
  const noAckKicked =
    log.split("lost connection: Too many unacknowledged chat messages").length === 2 &&
    noAckSteps.some((step) => !step.pass) &&
    noAckSteps.filter((step) => step.pass).length > 4000;
  const declineKicked =
    declineSteps.length === 1 &&
    declineSteps[0]!.pass &&
    log.split("Disconnecting Mvmcc due to resource pack").length === 2;
  const pass =
    error === null &&
    play &&
    verified &&
    loggedIn &&
    mock.joins.length === scenarios.length + 5 &&
    chat?.pass === true &&
    rejected &&
    unsignedRejected &&
    ackRejected &&
    signedCommands &&
    clientSettings &&
    capture.pass &&
    udpQuery &&
    twoClient &&
    acked &&
    noAckKicked &&
    indexRejected &&
    declineKicked &&
    secure;
  const results = {
    protocol: VANILLA.protocol,
    version: VANILLA.version,
    target: "vanilla-online",
    pass,
    java,
    online_mode: true,
    enforce_secure_profile: true,
    error,
    joins: mock.joins.length,
    verifies: mock.verifies,
    logged_in: loggedIn,
    chat,
    kick,
    signature_rejected: rejected,
    unsigned_rejected: unsignedRejected,
    ack_rejected: ackRejected,
    secure_chat: secure,
    signed_commands: signedCommands,
    client_settings: clientSettings,
    capture,
    udp_query: udpQuery,
    index_rejected: indexRejected,
    declined_pack_kicked: declineKicked,
    two_client: { pass: twoClient, witnessed, steps: twoClientSteps },
    chat_acks: {
      pass: acked,
      steps_passed: ackSteps.filter((step) => step.pass).length,
      last_steps: ackSteps.slice(-3),
      canary_kicked: noAckKicked,
      canary_steps_passed: noAckSteps.filter((step) => step.pass).length,
    },
    steps,
    client_log: clientLog.slice(-2500),
    server_log_tail: log.split(/\r?\n/).slice(-25),
  };
  const outDir = path.join(root, "results", String(VANILLA.protocol), "vanilla");
  await mkdir(outDir, { recursive: true });
  await writeFile(path.join(outDir, "online.json"), `${JSON.stringify(results, null, 2)}\n`);
  console.log(
    `online pass=${pass} play=${play} verified=${verified} logged_in=${loggedIn} signed=${chat?.pass === true} unsigned=${unsignedRejected} ack=${ackRejected} rejected=${rejected} commands=${signedCommands} settings=${clientSettings} capture=${capture.pass} query=${udpQuery} two_client=${twoClient} acks=${acked} no_ack_kicked=${noAckKicked} index=${indexRejected} pack_decline_kicked=${declineKicked} secure=${secure}`,
  );
  if (!pass) {
    // Artifacts are awkward to fetch; put the evidence in the job log too.
    console.log(JSON.stringify(results, null, 2));
    process.exitCode = 1;
  }
}

interface CapturedRow {
  dir: "in" | "out";
  state: string;
  name: string;
  len: number;
  body?: string;
  redacted?: boolean;
  omitted?: boolean;
}

/**
 * The "signed" scenario's frame capture: a real online join, in order, with the
 * encrypted login secret redacted and our signed chat's echo readable.
 */
async function checkCapture(dir: string): Promise<{ pass: boolean; frames: number; omitted: number; missing: string[] }> {
  const files = await readdir(dir).catch(() => [] as string[]);
  const file = files.find((name) => name.endsWith(".jsonl"));
  if (files.length !== 1 || !file) {
    return { pass: false, frames: 0, omitted: 0, missing: [`one capture file, found ${files.length}`] };
  }
  const lines = (await readFile(path.join(dir, file), "utf8"))
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  const header = JSON.parse(lines[0] ?? "{}") as { protocol?: number };
  const rows = lines.slice(1).map((line) => JSON.parse(line) as CapturedRow);
  const hex = (text: string) => Buffer.from(text, "utf8").toString("hex");
  // Expected frames, in this order (other frames may come between them).
  // The reply to a resource pack is its UUID and then the status.
  const status = (code: string) => (row: CapturedRow) => row.body?.length === 34 && row.body.endsWith(code);
  const expected: [CapturedRow["dir"], string, string, ((row: CapturedRow) => boolean)?][] = [
    ["out", "handshake", "minecraft:intention"],
    ["out", "login", "minecraft:hello"],
    // 26.4 replaced the encryption request with a key exchange and a switch-on step.
    ["in", "login", VANILLA.protocol >= 778 ? "minecraft:key" : "minecraft:hello"],
    ["out", "login", "minecraft:key", (row) => row.redacted === true && row.body === undefined],
    ...((VANILLA.protocol >= 778
      ? [["in", "login", "minecraft:apply_options"], ["out", "login", "minecraft:options_applied"]]
      : []) as [CapturedRow["dir"], string, string][]),
    ["in", "login", "minecraft:login_finished"],
    ["out", "login", "minecraft:login_acknowledged"],
    ["out", "configuration", "minecraft:client_information"],
    ["in", "configuration", "minecraft:resource_pack_push"],
    ["out", "configuration", "minecraft:resource_pack", status("03")],
    ["out", "configuration", "minecraft:resource_pack", status("04")],
    ["out", "configuration", "minecraft:resource_pack", status("00")],
    ["in", "configuration", "minecraft:finish_configuration"],
    ["in", "play", "minecraft:login"],
    ["out", "play", "minecraft:chat_session_update"],
    ["out", "play", "minecraft:chat", (row) => row.body?.includes(hex("online hello")) === true],
    ["in", "play", "minecraft:player_chat", (row) => row.body?.includes(hex("online hello")) === true],
  ];
  const missing: string[] = [];
  let at = 0;
  for (const [dirn, state, name, check] of expected) {
    const found = rows.findIndex(
      (row, i) => i >= at && row.dir === dirn && row.state === state && row.name === name && (check?.(row) ?? true),
    );
    if (found < 0) {
      missing.push(`${dirn} ${state} ${name}`);
    } else {
      at = found + 1;
    }
  }
  if (header.protocol !== VANILLA.protocol) {
    missing.push(`header protocol ${header.protocol}`);
  }
  const omitted = rows.filter((row) => row.omitted).length;
  return { pass: missing.length === 0, frames: rows.length, omitted, missing };
}

async function readSteps(eventsPath: string, count: number, timeoutMs: number): Promise<Step[]> {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    const text = await readFile(eventsPath, "utf8").catch(() => "");
    const rows = completeLines<Step>(text);
    if (rows.length >= count || rows.some((row) => !row.pass)) {
      return rows;
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  const text = await readFile(eventsPath, "utf8").catch(() => "");
  return completeLines<Step>(text);
}

function waitExit(child: ChildProcess, timeoutMs: number): Promise<void> {
  return new Promise((resolve) => {
    if (child.exitCode !== null) {
      resolve();
      return;
    }
    const timer = setTimeout(() => resolve(), timeoutMs);
    child.once("exit", () => {
      clearTimeout(timer);
      resolve();
    });
  });
}

function buildHeadless(): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn("cargo", ["build", "-p", "mvmcc-headless", "--manifest-path", path.join(core, "Cargo.toml")], {
      stdio: "inherit",
    });
    child.once("error", reject);
    child.once("exit", (code) => {
      if (code === 0) {
        resolve();
        return;
      }
      reject(new Error(`cargo build exited ${code}`));
    });
  });
}

main().catch((err: unknown) => {
  console.error(err);
  process.exitCode = 1;
});
