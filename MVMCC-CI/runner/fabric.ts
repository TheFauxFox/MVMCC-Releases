import { spawn, type ChildProcess } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { Rcon } from "../lib/rcon.ts";
import { waitForStatus } from "../lib/status.ts";
import { ensureFabricJar, resolvedFabric } from "../servers/fabric.ts";
import {
  VANILLA,
  freePort,
  javaMajor,
  launch,
  prepareRun,
  stopServer,
  waitUntilDone,
} from "../servers/vanilla.ts";
import { runDirectCommands } from "../lib/signed-commands.ts";
import { buildHeadless, exitCode, HEADLESS } from "../lib/headless.ts";
import { type Step, nextStep, send, waitForPlayer } from "../lib/scripted-run.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const password = "mvmcc-ci";
const name = "Mvmcc";

interface RunState {
  steps: Step[];
  rcon: { command: string; reply: string }[];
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
  const jar = await ensureFabricJar(path.join(root, ".cache"));
  const gamePort = await freePort();
  const rconPort = await freePort();
  const work = path.join(root, "work", `fabric-${VANILLA.protocol}`);
  await prepareRun(work, gamePort, rconPort, password);
  const server = launch(jar, work);
  const state: RunState = { steps: [], rcon: [], clientLog: "", conformanceExit: null, error: null };
  let headless: ChildProcess | undefined;
  try {
    await waitUntilDone(server, 180_000);
    await waitForStatus(gamePort, 20_000, VANILLA.protocol);
    const rcon = await Rcon.connect(rconPort, password);
    try {
      await drive(rcon, work, gamePort, state, (child) => {
        headless = child;
      });
    } finally {
      rcon.close();
    }
  } catch (err) {
    state.error = err instanceof Error ? err.message : String(err);
  } finally {
    if (headless && headless.exitCode === null) {
      headless.kill();
    }
    await stopServer(server);
  }

  const log = await readFile(path.join(work, "logs", "latest.log"), "utf8").catch(() => "");
  const lines = log.split(/\r?\n/);
  const chatLine = lines.find((line) => line.includes("[Not Secure]") && line.includes("hello from mvmcc")) ?? null;
  const loaderLine = lines.find((line) => line.includes("Fabric Loader")) ?? null;
  const decoded = state.steps.map((step) => step.evidence?.decoded ?? "");
  const saw = (token: string) => decoded.some((text) => text.includes(token));
  const list = state.rcon.find((row) => row.command === "list")?.reply ?? "";
  // The same jar again in online mode, for signed commands.
  const bin = HEADLESS;
  const commands = await runDirectCommands(jar, path.join(root, "work", `fabric-online-${VANILLA.protocol}`), bin);
  const pass =
    commands.pass &&
    state.error === null &&
    state.conformanceExit === 0 &&
    state.steps.length === 7 &&
    state.steps.every((step) => step.pass) &&
    saw("play") &&
    saw("ci-tellraw") &&
    saw("ci-say") &&
    saw("ci-msg") &&
    saw("hello from mvmcc") &&
    list.includes(name) &&
    chatLine !== null &&
    loaderLine !== null;

  const results = {
    protocol: VANILLA.protocol,
    version: resolvedFabric().version,
    target: "fabric",
    loader: resolvedFabric().loader,
    installer: resolvedFabric().installer,
    sha256: resolvedFabric().sha256,
    pass,
    java,
    ports: { game: gamePort, rcon: rconPort },
    error: state.error,
    rcon: state.rcon,
    server_log_loader: loaderLine,
    server_log_chat: chatLine,
    conformance_exit: state.conformanceExit,
    steps: state.steps,
    signed_commands: commands,
    client_log: state.clientLog.slice(-4000),
  };
  const outDir = path.join(root, "results", String(VANILLA.protocol), "fabric");
  await mkdir(outDir, { recursive: true });
  await writeFile(path.join(outDir, "results.json"), `${JSON.stringify(results, null, 2)}\n`);
  console.log(`results ${path.join(outDir, "results.json")} pass=${pass} signed_commands=${commands.pass}`);
  if (!pass) {
    // Artifacts are awkward to fetch; put the evidence in the job log too.
    console.log(JSON.stringify(results, null, 2));
  }
  if (!pass) {
    process.exitCode = 1;
  }
}

async function drive(
  rcon: Rcon,
  work: string,
  gamePort: number,
  state: RunState,
  adopt: (child: ChildProcess) => void,
): Promise<void> {
  const scenarioPath = path.join(work, "scenario.json");
  const eventsPath = path.join(work, "events.jsonl");
  const conformancePath = path.join(work, "conformance.json");
  await writeFile(scenarioPath, JSON.stringify(scenarioFor(gamePort), null, 2));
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

  await nextStep(eventsPath, state, 20_000);
  await nextStep(eventsPath, state, 30_000);
  state.rcon.push({ command: "list", reply: await waitForPlayer(rcon, name) });
  state.rcon.push(await send(rcon, `tellraw ${name} {"text":"ci-tellraw"}`));
  await nextStep(eventsPath, state, 20_000);
  state.rcon.push(await send(rcon, "say ci-say"));
  await nextStep(eventsPath, state, 20_000);
  state.rcon.push(await send(rcon, `msg ${name} ci-msg`));
  await nextStep(eventsPath, state, 20_000);
  await nextStep(eventsPath, state, 20_000);
  await nextStep(eventsPath, state, 20_000);
  state.conformanceExit = await finished;
}

function scenarioFor(port: number) {
  return {
    server: `127.0.0.1:${port}`,
    name,
    steps: [
      { query: "status", protocol: VANILLA.protocol },
      { expect: "status", equals: "play", timeout_ms: 20_000 },
      { expect: "chat", contains: "ci-tellraw", timeout_ms: 15_000 },
      { expect: "chat", contains: "ci-say", timeout_ms: 15_000 },
      { expect: "chat", contains: "ci-msg", timeout_ms: 15_000 },
      { send: "hello from mvmcc" },
      { expect: "chat", contains: "hello from mvmcc", timeout_ms: 15_000 },
    ],
  };
}

main().catch((err: unknown) => {
  console.error(err);
  process.exitCode = 1;
});
