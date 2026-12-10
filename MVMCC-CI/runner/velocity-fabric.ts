import { spawn, type ChildProcess } from "node:child_process";
import { copyFile, mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { discoveryJvm, velocityJvm } from "../lib/auth-jvm.ts";
import { waitForStatus } from "../lib/status.ts";
import { startMock, type MockServices } from "../mock-services/server.ts";
import { ensureFabricJar, resolvedFabric } from "../servers/fabric.ts";
import {
  ensureFabricApiMod,
  ensureProxyMod,
  writeFabricProxyConfig,
} from "../servers/fabric-proxy.ts";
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
import { buildHeadless, exitCode, HEADLESS } from "../lib/headless.ts";
import { nextStep } from "../lib/scripted-run.ts";
import { writeProxy, lineWith, waitForLog, stopProxy, logTail, FORWARDING_SECRET } from "../lib/velocity-proxy.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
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
  const fabricJar = await ensureFabricJar(cache);
  const velocityJar = await ensureVelocityJar(cache);
  const [proxyMod, fabricApi] = await Promise.all([ensureProxyMod(cache), ensureFabricApiMod(cache)]);
  const jvm = discoveryJvm(mock.discoveryUrl);
  const lobbyPort = await freePort();
  const survivalPort = await freePort();
  const lobbyRcon = await freePort();
  const survivalRcon = await freePort();
  const proxyPort = await freePort();
  const work = path.join(root, "work", `velocity-fabric-${VANILLA.protocol}`);
  const lobbyDir = path.join(work, "lobby");
  const survivalDir = path.join(work, "survival");
  const proxyDir = path.join(work, "proxy");
  await prepareFabricBackend(lobbyDir, lobbyPort, lobbyRcon, FORWARDING_SECRET, proxyMod, fabricApi);
  await prepareFabricBackend(survivalDir, survivalPort, survivalRcon, FORWARDING_SECRET, proxyMod, fabricApi);
  await writeProxy(proxyDir, proxyPort, lobbyPort, survivalPort);

  const lobby = launch(fabricJar, lobbyDir, jvm);
  const survival = launch(fabricJar, survivalDir, jvm);
  const proxy = launch(velocityJar, proxyDir, velocityJvm(mock.origin));
  const state: RunState = { steps: [], clientLog: "", conformanceExit: null, error: null };
  let headless: ChildProcess | undefined;
  try {
    await Promise.all([waitUntilDone(lobby, 180_000), waitUntilDone(survival, 180_000), waitForLog(proxy, "Listening on", 60_000)]);
    await waitForStatus(proxyPort, 20_000, VANILLA.protocol);
    await drive(work, proxyPort, mock, state, (child) => {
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
  const lobbyLoader = lineWith(lobbyLog, "Fabric Loader");
  const survivalLoader = lineWith(survivalLog, "Fabric Loader");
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
    plays === 2 &&
    switched &&
    secureLobby &&
    secureSurvival &&
    lobbyLoader !== null &&
    survivalLoader !== null &&
    proxyLog.includes(name) &&
    proxyLog.includes("survival") &&
    mock.joins.length >= 1;

  const results = {
    protocol: VANILLA.protocol,
    version: resolvedFabric().version,
    target: "velocity-fabric",
    forwarding: "modern",
    online_mode: true,
    proxy: resolvedVelocity(),
    fabric: { loader: resolvedFabric().loader, installer: resolvedFabric().installer },
    pass,
    java,
    ports: { proxy: proxyPort, lobby: lobbyPort, survival: survivalPort },
    error: state.error,
    lobby_loader: lobbyLoader,
    survival_loader: survivalLoader,
    lobby_chat: lobbyChat,
    survival_chat: survivalChat,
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
  const outDir = path.join(root, "results", String(VANILLA.protocol), "velocity-fabric");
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

async function prepareFabricBackend(
  dir: string,
  gamePort: number,
  rconPort: number,
  velocitySecret: string,
  proxyMod: string,
  fabricApi: string,
): Promise<void> {
  await prepareRun(dir, gamePort, rconPort, password, {
    "server-ip": "127.0.0.1",
    "online-mode": "true",
    "enforce-secure-profile": "true",
  });
  const mods = path.join(dir, "mods");
  await mkdir(mods, { recursive: true });
  await copyFile(proxyMod, path.join(mods, path.basename(proxyMod)));
  await copyFile(fabricApi, path.join(mods, path.basename(fabricApi)));
  await writeFabricProxyConfig(dir, velocitySecret);
}

async function drive(
  work: string,
  proxyPort: number,
  mock: MockServices,
  state: RunState,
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
  const total = scenarioFor(proxyPort, mock.origin).steps.length;
  for (let i = 0; i < total; i += 1) {
    await nextStep(eventsPath, state, 30_000);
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
    ],
  };
}

main().catch((err: unknown) => {
  console.error(err);
  process.exitCode = 1;
});

