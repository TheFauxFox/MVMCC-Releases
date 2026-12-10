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
import { commandSteps, commandsInLog } from "../lib/signed-commands.ts";
import { exitCode, HEADLESS } from "../lib/headless.ts";
import { nextStep } from "../lib/scripted-run.ts";
import { writeProxy, lineWith, waitForLog, stopProxy, logTail, FORWARDING_SECRET } from "../lib/velocity-proxy.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
const password = "mvmcc-ci";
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
  await prepareBackend(paperJar, lobbyDir, lobbyPort, lobbyRcon, FORWARDING_SECRET);
  await prepareBackend(paperJar, survivalDir, survivalPort, survivalRcon, FORWARDING_SECRET);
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
  const bin = HEADLESS;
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
