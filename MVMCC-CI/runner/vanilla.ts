import { spawn, type ChildProcess } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { Rcon } from "../lib/rcon.ts";
import { waitForStatus } from "../lib/status.ts";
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
import { runTellraw, type TellrawResult } from "../lib/tellraw.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
const soakMs = Number(process.env.MVMCC_SOAK_MS ?? 180_000);
const password = "mvmcc-ci";
const name = "Mvmcc";

interface Step {
  step: number;
  action: string;
  pass: boolean;
  evidence: { decoded?: string; json?: string; ping?: number; waited_ms?: number; sent?: string } | null;
}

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
  const jar = await ensureJar(path.join(root, ".cache"));
  const gamePort = await freePort();
  const rconPort = await freePort();
  const work = path.join(root, "work", `vanilla-${VANILLA.protocol}`);
  await prepareRun(work, gamePort, rconPort, password);
  const server = launch(jar, work);
  const state: RunState = { steps: [], rcon: [], clientLog: "", conformanceExit: null, error: null };
  let headless: ChildProcess | undefined;
  let tellraw: TellrawResult | null = null;
  try {
    await waitUntilDone(server, 90_000);
    await waitForStatus(gamePort);
    const rcon = await Rcon.connect(rconPort, password);
    try {
      await drive(rcon, work, gamePort, state, (child) => {
        headless = child;
      });
      const bin = path.join(core, "target", process.platform === "win32" ? "debug/mvmcc-headless.exe" : "debug/mvmcc-headless");
      tellraw = await runTellraw(rcon, work, gamePort, bin);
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
  const chatLine = log.split(/\r?\n/).find((line) => line.includes("[Not Secure]") && line.includes("hello from mvmcc")) ?? null;
  const decoded = state.steps.map((step) => step.evidence?.decoded ?? "");
  const saw = (token: string) => decoded.some((text) => text.includes(token));
  const list = state.rcon.find((row) => row.command === "list")?.reply ?? "";
  const pass =
    tellraw?.pass === true &&
    state.error === null &&
    state.conformanceExit === 0 &&
    state.steps.length === 9 &&
    state.steps.every((step) => step.pass) &&
    saw("play") &&
    saw("ci-tellraw") &&
    saw("ci-say") &&
    saw("ci-msg") &&
    saw("hello from mvmcc") &&
    saw("ci-soak") &&
    list.includes(name) &&
    chatLine !== null;

  const results = {
    protocol: VANILLA.protocol,
    version: VANILLA.version,
    target: "vanilla",
    pass,
    java,
    ports: { game: gamePort, rcon: rconPort },
    soak_ms: soakMs,
    error: state.error,
    rcon: state.rcon,
    server_log_chat: chatLine,
    conformance_exit: state.conformanceExit,
    steps: state.steps,
    tellraw,
    client_log: state.clientLog.slice(-4000),
  };
  const outDir = path.join(root, "results", String(VANILLA.protocol), "vanilla");
  await mkdir(path.join(outDir, "frames"), { recursive: true });
  await writeFile(path.join(outDir, "results.json"), `${JSON.stringify(results, null, 2)}\n`);
  await writeFile(path.join(outDir, "frames", "steps.json"), `${JSON.stringify(state.steps, null, 2)}\n`);
  console.log(`results ${path.join(outDir, "results.json")} pass=${pass}`);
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
  await writeFile(scenarioPath, JSON.stringify(scenarioFor(gamePort, soakMs), null, 2));
  await writeFile(eventsPath, "");
  const bin = path.join(
    core,
    "target",
    process.platform === "win32" ? "debug/mvmcc-headless.exe" : "debug/mvmcc-headless",
  );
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
  headless.once("exit", (code) => {
    state.conformanceExit = code;
  });

  await nextStep(eventsPath, state, 20_000);
  await nextStep(eventsPath, state, 30_000);
  state.rcon.push({ command: "list", reply: await waitForPlayer(rcon) });
  state.rcon.push(await send(rcon, `tellraw ${name} {"text":"ci-tellraw"}`));
  await nextStep(eventsPath, state, 20_000);
  state.rcon.push(await send(rcon, "say ci-say"));
  await nextStep(eventsPath, state, 20_000);
  state.rcon.push(await send(rcon, `msg ${name} ci-msg`));
  await nextStep(eventsPath, state, 20_000);
  await nextStep(eventsPath, state, 20_000);
  await nextStep(eventsPath, state, 20_000);
  await nextStep(eventsPath, state, soakMs + 20_000);
  state.rcon.push(await send(rcon, `tellraw ${name} {"text":"ci-soak"}`));
  await nextStep(eventsPath, state, 20_000);
  state.conformanceExit = await exitCode(headless);
}

function scenarioFor(port: number, soak: number) {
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
      { wait_ms: soak },
      { expect: "chat", contains: "ci-soak", timeout_ms: 15_000 },
    ],
  };
}

async function waitForPlayer(rcon: Rcon): Promise<string> {
  const started = Date.now();
  let reply = "";
  while (Date.now() - started < 10_000) {
    reply = await rcon.command("list");
    if (reply.includes(name)) {
      return reply;
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error(`player ${name} did not appear in list: ${reply}`);
}

async function send(rcon: Rcon, command: string): Promise<{ command: string; reply: string }> {
  return { command, reply: await rcon.command(command) };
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
