// Secure chat on 1.19 to 26.2 (`signed.ts 1.20.1`), against a vanilla server that
// enforces it. `server-legacy.ts` shows that good signatures are accepted; this shows
// that bad ones are not, that another client can verify ours, and that received chat is
// acknowledged. The negative cases come from `mvmcc-headless conformance`.
import { spawn, type ChildProcess } from "node:child_process";
import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { completeLines } from "../lib/events.ts";
import { verifyWitnessed, verifyWitnessed119, type Witnessed } from "../lib/signatures.ts";
import { waitForStatus } from "../lib/status.ts";
import { startMock } from "../mock-services/server.ts";
import { mockHosts, trustMock } from "../servers/legacy-auth.ts";
import { FAMILY } from "../servers/legacy-versions.ts";
import { MODERN, TABLED } from "../servers/modern-versions.ts";
import { fetchJar, freePort, javaMajor, launch, prepareRun, stopServer, waitUntilDone } from "../servers/vanilla.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
const bin = path.join(core, "target", "debug", process.platform === "win32" ? "mvmcc-headless.exe" : "mvmcc-headless");
const release = [...FAMILY, ...TABLED, ...MODERN].find((entry) => entry.version === process.argv[2] && entry.protocol >= 759);
const name = "Mvmcc";
/** The first protocol whose server refuses a badly signed line instead of kicking. */
const LENIENT_FROM = 766;
const witness = "Witness";
const witnessedChat = "two witness hello";
const witnessedWhisper = "two witness whisper";
// Whispers to ourselves. A server waits on at most 4096 signed messages, and counts a
// self-whisper's two copies once, as they share a signature.
const whispers = 4200;
// Sent without waiting in between: within the client's command and event queues.
const batch = 20;

interface Step {
  action: string;
  pass: boolean;
}

interface Scenario {
  name: string;
  steps: object[];
}

const play = { expect: "status", equals: "play", timeout_ms: 20_000 };
const says = (contains: string) => ({ expect: "chat", contains, timeout_ms: 10_000 });
// Where 26.3 drops a badly signed line, these versions disconnect for it.
const kicked = (contains: string) => ({ expect: "kick", contains, timeout_ms: 10_000 });
const unsigned = kicked("missing or invalid signature");

const scenarios: Scenario[] = [
  { name: "signed", steps: [play, { send: "online hello" }, says("online hello")] },
  { name: "unsigned", steps: [play, { send: "online unsigned", signature: "unsigned" }, unsigned] },
  { name: "ack", steps: [play, { send: "online ack", signature: "bad-ack" }, kicked("validation")] },
  {
    name: "command",
    steps: [
      play,
      { send: "/me online signed me" },
      says("online signed me"),
      { send: "/msg Mvmcc online signed whisper" },
      says("online signed whisper"),
      // Nothing to sign.
      { send: "/list" },
      says("players online: Mvmcc"),
      // Clicked commands never carry our signature: held back, or sent unsigned.
      { send: "/msg Mvmcc clicked whisper", signature: "click" },
      { expect: "held", equals: "/msg Mvmcc clicked whisper", timeout_ms: 5_000 },
      { expect_none: "chat", contains: "clicked whisper", for_ms: 2_000 },
      { send: "list", signature: "click" },
      says("players online: Mvmcc"),
    ],
  },
  // The canary for command signing.
  { name: "bare-command", steps: [play, { send: "/me online unsigned me", signature: "unsigned" }, unsigned] },
  {
    name: "index",
    steps: [
      play,
      { send: "index in order" },
      says("index in order"),
      { send: "index skipped", signature: "skip-index" },
      unsigned,
    ],
  },
  { name: "corrupt", steps: [play, { send: "online corrupt", signature: "corrupt" }, unsigned] },
];

async function main(): Promise<void> {
  if (!release) throw new Error("usage: signed.ts <release of 1.19 to 26.2>");
  // 1.19 has no acknowledgements and no chain, so nothing to get wrong in either.
  const chained = release.protocol >= 760;
  // From 1.19.3 only what is received is counted, so one client can flood itself.
  const sessions = release.protocol >= 761;
  // 1.19 drops a badly signed line with a warning and keeps us, and does not mind a
  // command without signatures (the two-client check still verifies ours).
  const dropped = (label: string, signature: string): Scenario => ({
    name: label,
    steps: [play, { send: `online ${label}`, signature }, { send: `after ${label}` }, says(`after ${label}`)],
  });
  // The newer servers refuse a badly signed line and keep us, saying so in their log
  // or in chat; after one wrong index they refuse everything.
  const lenient = release.protocol >= LENIENT_FROM;
  const refused = (label: string, signature: string, text = `online ${label}`): Scenario => ({
    name: label,
    steps: [play, { send: text, signature }, { wait_ms: 1500 }],
  });
  const kept: Scenario[] = [
    ...scenarios.filter((scenario) => ["signed", "ack", "command"].includes(scenario.name)),
    refused("unsigned", "unsigned"),
    refused("bare-command", "unsigned", "/me online unsigned me"),
    refused("corrupt", "corrupt"),
    {
      name: "index",
      steps: [
        play,
        { send: "index in order" },
        says("index in order"),
        { send: "index skipped", signature: "skip-index" },
        says("Chat had an invalid signature"),
        { send: "index after" },
        says("Chat disabled due to broken chain"),
      ],
    },
  ];
  const tested = lenient
    ? kept
    : chained
    ? scenarios
    : [
        ...scenarios.filter((scenario) => ["signed", "command"].includes(scenario.name)),
        dropped("unsigned", "unsigned"),
        dropped("corrupt", "corrupt"),
      ];
  if ((await javaMajor()) !== 25) throw new Error("Java 25 is required");
  await buildHeadless();
  // This release's pin, passed straight in: `servers/vanilla.ts` is imported above, so its
  // `VANILLA` (read from the environment at load) is already the newest release.
  let jar = await fetchJar(path.join(root, ".cache"), release);
  const mock = await startMock();
  const work = path.join(root, "work", `signed-${release.protocol}`);
  await rm(work, { recursive: true, force: true });
  const port = await freePort();
  await prepareRun(work, port, await freePort(), "mvmcc-ci", {
    "online-mode": "true",
    "enforce-secure-profile": "true",
    "level-type": release.protocol >= 764 ? "minecraft:flat" : "FLAT",
  });
  if (release.protocol < 763) {
    const patched = path.join(work, "server-mock-key.jar");
    await trustMock(jar, patched, mock.certificateKey);
    jar = patched;
  }
  const server = launch(jar, work, mockHosts(mock.origin));
  let clientLog = "";

  // Starts one headless client on a scenario; `rows` waits for its steps.
  const start = async (label: string, player: string, steps: object[], flags: string[] = []) => {
    const scenarioPath = path.join(work, `${label}.json`);
    const eventsPath = path.join(work, `${label}.jsonl`);
    await writeFile(
      scenarioPath,
      JSON.stringify({ server: `127.0.0.1:${port}`, name: player, services: mock.origin, steps }, null, 2),
    );
    await writeFile(eventsPath, "");
    const args = ["conformance", scenarioPath, "--out", path.join(work, `${label}-out.json`), "--events", eventsPath];
    const child = spawn(bin, [...args, ...flags], { stdio: ["ignore", "pipe", "pipe"] });
    for (const stream of [child.stdout, child.stderr]) {
      stream?.on("data", (chunk: Buffer) => {
        clientLog += chunk.toString("utf8");
      });
    }
    return {
      rows: (count: number, timeoutMs = 40_000) => readSteps(eventsPath, count, timeoutMs),
      stop: async () => {
        if (child.exitCode === null) child.kill();
        await exited(child);
      },
    };
  };

  const results: Record<string, Step[]> = {};
  let error: string | null = null;
  const captureDir = path.join(work, "capture-witness");
  try {
    await waitUntilDone(server, 120_000);
    await waitForStatus(port, 20_000, release.protocol);
    for (const scenario of tested) {
      const client = await start(scenario.name, name, scenario.steps);
      results[scenario.name] = await client.rows(scenario.steps.length);
      await client.stop();
    }

    // Two clients: Witness records its frames while Mvmcc chats and whispers to it.
    const listening = [play, says(witnessedChat), says(`whispers to you: ${witnessedWhisper}`)];
    const listener = await start("witness", witness, listening, ["--capture", captureDir]);
    try {
      await listener.rows(1);
      const speaking = [
        play,
        { send: witnessedChat },
        says(witnessedChat),
        { send: `/msg ${witness} ${witnessedWhisper}` },
        says(witnessedWhisper),
      ];
      const speaker = await start("speaker", name, speaking);
      results.speaker = await speaker.rows(speaking.length);
      results.witness = await listener.rows(listening.length);
      await speaker.stop();
    } finally {
      await listener.stop();
    }

    // Receiving a lot of signed chat: the client has to acknowledge it as it goes.
    const flood = [
      play,
      // Time for the op below, which lifts the server's chat spam limit.
      { wait_ms: 3_000 },
      ...Array.from({ length: whispers / batch }, (_, b) => [
        ...Array.from({ length: batch }, (_, i) => ({ send: `/msg ${name} ack ${b * batch + i}` })),
        says(`: ack ${(b + 1) * batch - 1}`),
      ]).flat(),
      { send: "ack still here" },
      says("ack still here"),
    ];
    // Then the canary: the same with acknowledgements switched off must be kicked.
    const canaries = [["acks", []], ["no-acks", ["--fault", "skipped-chat-ack"]]] as const;
    for (const [label, flags] of chained ? canaries : []) {
      if (sessions) {
        const receiver = await start(label, name, flood, [...flags]);
        await receiver.rows(1);
        server.stdin?.write(`op ${name}\n`);
        results[label] = await receiver.rows(flood.length, 300_000);
        await receiver.stop();
        continue;
      }
      // In 1.19.2 every message sent acknowledges too, so the one flooded says
      // nothing until it is over.
      const listening = [
        play,
        { expect: "chat", contains: `: ack ${whispers - 1}`, timeout_ms: 300_000 },
        { send: "ack still here" },
        says("ack still here"),
      ];
      const receiver = await start(label, witness, listening, [...flags]);
      await receiver.rows(1);
      const steps = [
        play,
        { wait_ms: 3_000 },
        ...Array.from({ length: whispers / batch }, (_, b) => [
          ...Array.from({ length: batch }, (_, i) => ({ send: `/msg ${witness} ack ${b * batch + i}` })),
          says(`: ack ${(b + 1) * batch - 1}`),
        ]).flat(),
      ];
      const sender = await start(`${label}-sender`, name, steps);
      await sender.rows(1);
      server.stdin?.write(`op ${name}\n`);
      results[label] = await receiver.rows(listening.length, 300_000);
      await sender.stop();
      await receiver.stop();
    }
  } catch (err) {
    error = err instanceof Error ? err.message : String(err);
  } finally {
    await stopServer(server);
    await mock.close();
  }

  const log = await readFile(path.join(work, "logs", "latest.log"), "utf8").catch(() => "");
  const passed = (label: string, count: number) =>
    results[label]?.length === count && results[label].every((step) => step.pass);
  const ran = tested.every((scenario) => passed(scenario.name, scenario.steps.length));
  const expected = [witnessedChat, witnessedWhisper];
  const witnessed: Witnessed = sessions
    ? await verifyWitnessed(captureDir, name, mock.certificateKey, expected, release.protocol >= 770)
    : await verifyWitnessed119(captureDir, name, mock.certificateKey, expected, chained);
  const checks: Record<string, boolean> = {
    every_scenario_ran: ran,
    signed_chat: log.includes("<Mvmcc> online hello") && !log.includes("[Not Secure] <"),
    // 1.19 logs an emote as if it were said.
    signed_commands: log.includes(chained ? "* Mvmcc online signed me" : "<Mvmcc> online signed me"),
    unsigned_chat_refused: !log.includes("<Mvmcc> online unsigned"),
    unsigned_command_refused: !log.includes("* Mvmcc online unsigned me"),
    bad_ack_refused: !log.includes("<Mvmcc> online ack"),
    skipped_index_refused: log.includes("<Mvmcc> index in order") && !log.includes("<Mvmcc> index skipped"),
    corrupt_refused: !log.includes("<Mvmcc> online corrupt"),
    two_client: passed("speaker", 5) && passed("witness", 3) && witnessed.pass,
    acknowledged: sessions
      ? passed("acks", whispers + whispers / batch + 4) && log.includes("<Mvmcc> ack still here")
      : passed("acks", 4) && log.includes("<Witness> ack still here"),
    // Kicked for it, and only after receiving for a while.
    no_ack_kicked:
      log.split("lost connection: Too many unacknowledged chat messages").length === 2 &&
      (!sessions || (results["no-acks"]?.filter((step) => step.pass).length ?? 0) > 4000),
  };
  if (lenient) {
    // Refused by name, not merely lost.
    checks.unsigned_chat_refused &&= log.includes("missing profile public key");
    checks.unsigned_command_refused &&= log.includes("but the command requires signable arguments");
    checks.corrupt_refused &&= log.split("Chat had an invalid signature").length === 3;
  }
  if (!chained) {
    const absent = ["unsigned_command_refused", "bad_ack_refused", "skipped_index_refused", "acknowledged", "no_ack_kicked"];
    for (const key of absent) delete checks[key];
    // Refused by name, not merely lost.
    for (const label of ["unsigned", "corrupt"]) {
      checks[`${label === "unsigned" ? "unsigned_chat" : "corrupt"}_refused`] &&= log.includes(
        `invalid signature: 'online ${label}'`,
      );
    }
  }
  const pass = error === null && Object.values(checks).every(Boolean);
  const out = { protocol: release.protocol, version: release.version, pass, error, checks, witnessed };
  const outDir = path.join(root, "results", String(release.protocol), "vanilla");
  await mkdir(outDir, { recursive: true });
  await writeFile(path.join(outDir, "signed.json"), `${JSON.stringify(out, null, 2)}\n`);
  const summary = Object.entries(checks).map(([key, value]) => `${key}=${value}`);
  console.log(`signed-${release.version} pass=${pass} ${summary.join(" ")}`);
  if (!pass) {
    const failed = Object.fromEntries(
      Object.entries(results).map(([label, steps]) => [label, steps.filter((step) => !step.pass)]),
    );
    console.log(JSON.stringify({ ...out, failed, client_log: clientLog.slice(-2000) }, null, 2));
    // What the server said about the lines it was sent.
    console.log(log.split(/\r?\n/).filter((line) => !/ack \d+|\[CHAT\]/.test(line)).slice(-60).join("\n"));
    process.exitCode = 1;
  }
}

async function readSteps(eventsPath: string, count: number, timeoutMs: number): Promise<Step[]> {
  const started = Date.now();
  for (;;) {
    const rows = completeLines<Step>(await readFile(eventsPath, "utf8").catch(() => ""));
    const done = rows.length >= count || rows.some((row) => !row.pass);
    if (done || Date.now() - started > timeoutMs) return rows;
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}

function exited(child: ChildProcess): Promise<void> {
  return new Promise((resolve) => {
    if (child.exitCode !== null) return resolve();
    const timer = setTimeout(resolve, 5_000);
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
    child.once("exit", (code) => (code === 0 ? resolve() : reject(new Error(`cargo build exited ${code}`))));
  });
}

// Exiting also ends the server and clients we started.
setTimeout(() => {
  console.error("timed out after 15 minutes");
  process.exit(124);
}, 15 * 60_000).unref();

main().catch((err: unknown) => {
  console.error(err);
  process.exit(1);
});
