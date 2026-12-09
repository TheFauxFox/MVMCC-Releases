import { spawn, type ChildProcess } from "node:child_process";
import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { discoveryJvm, velocityJvm } from "../lib/auth-jvm.ts";
import { waitForStatus } from "../lib/status.ts";
import { startMock, type MockServices } from "../mock-services/server.ts";
import { ensurePaperJar, resolvedPaper } from "../servers/paper.ts";
import {
  VANILLA,
  freePort,
  javaMajor,
  launch,
  prepareRun,
  stopServer,
  waitUntilDone,
} from "../servers/vanilla.ts";
import { ensureVelocityJar, resolvedVelocity } from "../servers/velocity.ts";
import { completeLines } from "../lib/events.ts";
import { commandSteps, commandsInLog } from "../lib/signed-commands.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
const password = "mvmcc-ci";
const secret = "mvmcc-velocity-secret";
const name = "Mvmcc";

interface Step {
  step: number;
  action: string;
  pass: boolean;
  evidence: { decoded?: string } | null;
}

interface RunState {
  steps: Step[];
  clientLog: string;
  conformanceExit: number | null;
  error: string | null;
}

async function main(): Promise<void> {
  const java = await javaMajor();
  if (java !== VANILLA.java) {
    throw new Error(`Java ${VANILLA.java} is required, found ${java}`);
  }
  await buildHeadless();
  const mock = await startMock();
  const cache = path.join(root, ".cache");
  const jvm = discoveryJvm(mock.discoveryUrl);
  const paperJar = await ensurePaperJar(cache);
  const velocityJar = await ensureVelocityJar(cache);
  const lobbyPort = await freePort();
  const survivalPort = await freePort();
  const lobbyRcon = await freePort();
  const survivalRcon = await freePort();
  const proxyPort = await freePort();
  const work = path.join(root, "work", `velocity-${VANILLA.protocol}`);
  const lobbyDir = path.join(work, "lobby");
  const survivalDir = path.join(work, "survival");
  const proxyDir = path.join(work, "proxy");
  await prepareBackend(paperJar, lobbyDir, lobbyPort, lobbyRcon, secret);
  await prepareBackend(paperJar, survivalDir, survivalPort, survivalRcon, secret);
  await writeProxy(proxyDir, proxyPort, lobbyPort, survivalPort);

  const lobby = launch(paperJar, lobbyDir, jvm);
  const survival = launch(paperJar, survivalDir, jvm);
  const proxy = launch(velocityJar, proxyDir, velocityJvm(mock.origin));
  const state: RunState = { steps: [], clientLog: "", conformanceExit: null, error: null };
  let headless: ChildProcess | undefined;
  try {
    await Promise.all([waitUntilDone(lobby, 180_000), waitUntilDone(survival, 180_000), waitForLog(proxy, "Listening on", 60_000)]);
    await waitForStatus(proxyPort, 20_000, VANILLA.protocol);
    const kick = () => survival.stdin?.write(`kick ${name} ci-kick
`);
    await drive(work, proxyPort, mock, state, kick, (child) => {
      headless = child;
    });
  } catch (err) {
    state.error = err instanceof Error ? err.message : String(err);
  } finally {
    if (headless && headless.exitCode === null) {
      headless.kill();
    }
    await mock.close();
    await stopProxy(proxy);
    await stopServer(lobby);
    await stopServer(survival);
  }

  const lobbyLog = await readFile(path.join(lobbyDir, "logs", "latest.log"), "utf8").catch(() => "");
  const survivalLog = await readFile(path.join(survivalDir, "logs", "latest.log"), "utf8").catch(() => "");
  const proxyLog = await readFile(path.join(proxyDir, "logs", "latest.log"), "utf8").catch(() => "");
  const lobbyChat = lineWith(lobbyLog, "hello from lobby");
  const survivalChat = lineWith(survivalLog, "hello from survival");
  const lastAfterKick = `after kick ${AFTER_KICK_LINES - 1}`;
  const afterKickChat = lineWith(lobbyLog, lastAfterKick);
  const queuedChat = lineWith(survivalLog, `queued ${QUEUED_LINES - 1}`);
  const brokenChat = /invalid signature|broken chain|chat_validation_failed/i.test(lobbyLog + survivalLog + state.clientLog);
  const kicked = survivalLog.includes("lost connection: ci-kick");
  const switched = state.steps.some((step) => step.action === "expect status" && step.evidence?.decoded === "configuration" && step.pass);
  const plays = state.steps.filter((step) => step.action === "expect status" && step.evidence?.decoded === "play" && step.pass).length;
  const secureLobby = lobbyChat !== null && !lobbyChat.includes("[Not Secure]");
  const secureSurvival = survivalChat !== null && !survivalChat.includes("[Not Secure]");
  const lobbyCommands = commandsInLog(lobbyLog, "lobby");
  const survivalCommands = commandsInLog(survivalLog, "survival");
  const pass =
    lobbyCommands.pass &&
    survivalCommands.pass &&
    state.error === null &&
    state.conformanceExit === 0 &&
    state.steps.length === scenarioFor(proxyPort, mock.origin).steps.length &&
    state.steps.every((step) => step.pass) &&
    plays === 4 &&
    kicked &&
    afterKickChat !== null &&
    queuedChat !== null &&
    !queuedChat.includes("[Not Secure]") &&
    !afterKickChat.includes("[Not Secure]") &&
    !brokenChat &&
    switched &&
    secureLobby &&
    secureSurvival &&
    proxyLog.includes(name) &&
    proxyLog.includes("survival") &&
    mock.joins.length >= 1;

  const results = {
    protocol: VANILLA.protocol,
    version: resolvedPaper().version,
    target: "velocity",
    forwarding: "modern",
    online_mode: true,
    proxy: resolvedVelocity(),
    paper: { version: resolvedPaper().version, build: resolvedPaper().build },
    pass,
    java,
    ports: { proxy: proxyPort, lobby: lobbyPort, survival: survivalPort },
    error: state.error,
    lobby_chat: lobbyChat,
    survival_chat: survivalChat,
    after_kick_chat: afterKickChat,
    queued_chat: queuedChat,
    broken_chat: brokenChat,
    conformance_exit: state.conformanceExit,
    lobby_commands: lobbyCommands,
    survival_commands: survivalCommands,
    steps: state.steps,
    client_log: state.clientLog.slice(-4000),
    // Server-side view, so a failed login shows the proxy's reason.
    mock_joins: mock.joins.length,
    mock_verifies: mock.verifies,
    proxy_log: await logTail(proxyDir),
    lobby_log: await logTail(lobbyDir),
    survival_log: await logTail(survivalDir),
  };
  const outDir = path.join(root, "results", String(VANILLA.protocol), "velocity");
  await mkdir(outDir, { recursive: true });
  await writeFile(path.join(outDir, "results.json"), `${JSON.stringify(results, null, 2)}\n`);
  console.log(`results ${path.join(outDir, "results.json")} pass=${pass}`);
  if (!pass) {
    // Artifacts are awkward to fetch; put the evidence in the job log too.
    console.log(JSON.stringify(results, null, 2));
  }
  if (!pass) {
    process.exitCode = 1;
  }
}

async function prepareBackend(
  jar: string,
  dir: string,
  gamePort: number,
  rconPort: number,
  velocitySecret: string,
): Promise<void> {
  const configPath = path.join(dir, "config", "paper-global.yml");
  const existing = await readFile(configPath, "utf8").catch(() => "");
  // Reuse only a config whose velocity block is right: the bungee-cord block has an
  // `online-mode: true` of its own. Anything else is generated afresh.
  const configured = new RegExp(
    `velocity:\r?\n {4}enabled: true\r?\n {4}online-mode: true\r?\n {4}secret: '?${velocitySecret}`,
  );
  if (configured.test(existing)) {
    await prepareRun(dir, gamePort, rconPort, password, {
      "server-ip": "127.0.0.1",
      "online-mode": "false",
      "enforce-secure-profile": "true",
    });
    return;
  }
  await prepareRun(dir, gamePort, rconPort, password, {
    "server-ip": "127.0.0.1",
    // Behind Velocity the backend must be offline ("Backend server is online-mode!");
    // Paper takes secure chat from proxies.velocity.online-mode instead.
    "online-mode": "false",
    "enforce-secure-profile": "true",
  });
  await rm(configPath, { force: true });
  const child = launch(jar, dir);
  try {
    await waitUntilDone(child, 180_000);
  } finally {
    await stopServer(child);
  }
  const config = await readFile(configPath, "utf8");
  const patched = enableVelocity(config, velocitySecret);
  if (patched === config) {
    throw new Error(`paper-global.yml in ${dir} has no velocity block to enable`);
  }
  await writeFile(configPath, patched);
}

async function writeProxy(dir: string, proxyPort: number, lobbyPort: number, survivalPort: number): Promise<void> {
  await mkdir(dir, { recursive: true });
  await writeFile(path.join(dir, "forwarding.secret"), secret);
  await writeFile(path.join(dir, "velocity.toml"), velocityToml(proxyPort, lobbyPort, survivalPort));
}

function velocityToml(proxyPort: number, lobbyPort: number, survivalPort: number): string {
  return `config-version = "2.9"
bind = "127.0.0.1:${proxyPort}"
motd = "mvmcc-ci"
show-max-players = 20
online-mode = true
force-key-authentication = false
prevent-client-proxy-connections = false
player-info-forwarding-mode = "modern"
forwarding-secret-file = "forwarding.secret"
announce-forge = false
kick-existing-players = false
sample-players-in-ping = false
enable-player-address-logging = true

[ping-passthrough]
version = false
players = false
description = false
favicon = false
modinfo = false

[packet-limiter]
interval = 7
packets-per-second = -1
bytes-per-second = -1
decompressed-bytes-per-second = 5242880

[servers]
lobby = "127.0.0.1:${lobbyPort}"
survival = "127.0.0.1:${survivalPort}"
try = ["lobby"]

[forced-hosts]

[advanced]
compression-threshold = 256
compression-level = -1
login-ratelimit = 0
connection-timeout = 5000
read-timeout = 30000
haproxy-protocol = false
tcp-fast-open = false
bungee-plugin-message-channel = true
show-ping-requests = false
failover-on-unexpected-server-disconnect = true
announce-proxy-commands = true
log-command-executions = true
log-player-connections = true
accepts-transfers = false
enable-reuse-port = false
command-rate-limit = 0
forward-commands-if-rate-limited = true
kick-after-rate-limited-commands = 0
tab-complete-rate-limit = 0
kick-after-rate-limited-tab-completes = 0

[query]
enabled = false
port = ${proxyPort}
map = "Velocity"
show-plugins = false
`;
}

async function drive(
  work: string,
  proxyPort: number,
  mock: MockServices,
  state: RunState,
  kick: () => void,
  adopt: (child: ChildProcess) => void,
): Promise<void> {
  const scenarioPath = path.join(work, "scenario.json");
  const eventsPath = path.join(work, "events.jsonl");
  const conformancePath = path.join(work, "conformance.json");
  await writeFile(scenarioPath, JSON.stringify(scenarioFor(proxyPort, mock.origin), null, 2));
  await writeFile(eventsPath, "");
  const bin = path.join(core, "target", process.platform === "win32" ? "debug/mvmcc-headless.exe" : "debug/mvmcc-headless");
  const headless = spawn(bin, ["conformance", scenarioPath, "--out", conformancePath, "--events", eventsPath], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  adopt(headless);
  headless.stdout?.on("data", (chunk: Buffer) => {
    state.clientLog += chunk.toString("utf8");
  });
  headless.stderr?.on("data", (chunk: Buffer) => {
    state.clientLog += chunk.toString("utf8");
  });
  const finished = exitCode(headless).then((code) => {
    state.conformanceExit = code;
    return code;
  });
  const steps: object[] = scenarioFor(proxyPort, mock.origin).steps;
  for (const step of steps) {
    await nextStep(eventsPath, state, 30_000);
    if (step === KICK_HERE) {
      kick();
    }
  }
  state.conformanceExit = await finished;
}

function scenarioFor(port: number, services: string) {
  return {
    server: `127.0.0.1:${port}`,
    name,
    services,
    steps: [
      { query: "status", protocol: VANILLA.protocol },
      { expect: "status", equals: "play", timeout_ms: 20_000 },
      { send: "hello from lobby" },
      { expect: "chat", contains: "hello from lobby", timeout_ms: 15_000 },
      // Signed commands through the proxy, before and after a switch.
      ...commandSteps("lobby"),
      { send: "/server survival" },
      { expect: "status", equals: "configuration", timeout_ms: 20_000 },
      { expect: "status", equals: "play", timeout_ms: 20_000 },
      { send: "hello from survival" },
      { expect: "chat", contains: "hello from survival", timeout_ms: 15_000 },
      ...commandSteps("survival"),
      // The runner has survival kick us here; Velocity then moves us to the try server,
      // and signed chat must keep working there. (A spam kick did this before, but lines
      // still arriving as the backend dropped us crash Velocity's chat queue.)
      KICK_HERE,
      { expect: "status", equals: "play", timeout_ms: 20_000 },
      { expect: "chat", contains: "kicked from survival", timeout_ms: 20_000 },
      ...Array.from({ length: AFTER_KICK_LINES }, (_, i) => [
        { send: `after kick ${i}` },
        { expect: "chat", contains: `after kick ${i}`, timeout_ms: 15_000 },
      ]).flat(),
      // Lines typed during a switch are queued and must wait until the backend confirms
      // the new chat session; sent sooner, the first one can land before the session and
      // the backend's chain index starts one behind ours.
      { send: "/server survival" },
      { expect: "status", equals: "configuration", timeout_ms: 20_000 },
      ...Array.from({ length: QUEUED_LINES }, (_, i) => ({ send: `queued ${i}` })),
      { expect: "status", equals: "play", timeout_ms: 20_000 },
      ...Array.from({ length: QUEUED_LINES }, (_, i) => ({
        expect: "chat",
        contains: `queued ${i}`,
        timeout_ms: 15_000,
      })),
    ],
  };
}

/** A pause in the scenario that marks when to kick from survival. */
const KICK_HERE = { wait_ms: 500 };
/** Lines that must be accepted on the server Velocity moved us to. */
const AFTER_KICK_LINES = 5;
/** Lines typed while switching servers, sent once the new session is confirmed. */
const QUEUED_LINES = 3;

function lineWith(log: string, text: string): string | null {
  return log.split(/\r?\n/).find((line) => line.includes(text)) ?? null;
}

function waitForLog(child: ChildProcess, needle: string, timeoutMs: number): Promise<void> {
  return new Promise((resolve, reject) => {
    let log = "";
    const timer = setTimeout(() => {
      reject(new Error(`velocity did not log "${needle}" within ${timeoutMs}ms\n${log.slice(-2000)}`));
    }, timeoutMs);
    const onData = (chunk: Buffer) => {
      log += chunk.toString("utf8");
      if (log.includes(needle)) {
        clearTimeout(timer);
        resolve();
      }
    };
    child.stdout?.on("data", onData);
    child.stderr?.on("data", onData);
    child.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`velocity exited ${code} before ${needle}\n${log.slice(-2000)}`));
    });
  });
}

async function stopProxy(child: ChildProcess): Promise<void> {
  if (child.exitCode !== null || child.killed) {
    return;
  }
  child.stdin?.write("shutdown\n");
  await new Promise<void>((resolve) => {
    const timer = setTimeout(() => {
      child.kill();
      resolve();
    }, 15_000);
    child.once("exit", () => {
      clearTimeout(timer);
      resolve();
    });
  });
}

async function nextStep(eventsPath: string, state: RunState, timeoutMs: number): Promise<void> {
  const index = state.steps.length;
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    const text = await readFile(eventsPath, "utf8").catch(() => "");
    const row = completeLines<Step>(text)
      .find((item) => item.step === index);
    if (row) {
      state.steps.push(row);
      if (!row.pass) {
        throw new Error(`step ${index} ${row.action} failed`);
      }
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error(`timed out waiting for step ${index}`);
}

function exitCode(child: ChildProcess): Promise<number> {
  return new Promise((resolve, reject) => {
    if (child.exitCode !== null) {
      resolve(child.exitCode);
      return;
    }
    child.once("error", reject);
    child.once("exit", (code) => resolve(code ?? 1));
  });
}

function buildHeadless(): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn(
      "cargo",
      ["build", "-p", "mvmcc-headless", "--manifest-path", path.join(core, "Cargo.toml")],
      { stdio: "inherit" },
    );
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

async function logTail(dir: string): Promise<string> {
  const text = await readFile(path.join(dir, "logs", "latest.log"), "utf8").catch(() => "");
  // Warnings, errors and exception headers from the whole log (stack frames dropped),
  // then the last lines: a long stack trace would otherwise push the cause out.
  const notable = text
    .split(/\r?\n/)
    .filter((line) => /WARN|ERROR|Exception|Caused by|disconnect/i.test(line) && !/^\s+at /.test(line))
    .slice(-40)
    .join("\n");
  return `${notable}\n--- tail ---\n${text.slice(-1500)}`;
}

/**
 * Turns on modern forwarding in paper-global.yml. Newer Paper puts comments between the keys,
 * so read the `velocity:` block line by line instead of matching its exact text.
 */
export function enableVelocity(config: string, secret: string): string {
  const lines = config.split(/(\r?\n)/);
  const start = lines.findIndex((line) => /^ {2}velocity:\s*$/.test(line));
  if (start < 0) {
    return config;
  }
  let enabled = false;
  let hasSecret = false;
  for (let i = start + 2; i < lines.length; i += 2) {
    const line = lines[i];
    if (line.trim() !== "" && !/^ {4}/.test(line)) {
      break;
    }
    if (/^ {4}enabled:/.test(line)) {
      lines[i] = "    enabled: true";
      enabled = true;
    } else if (/^ {4}secret:/.test(line)) {
      lines[i] = `    secret: '${secret}'`;
      hasSecret = true;
    }
  }
  return enabled && hasSecret ? lines.join("") : config;
}
