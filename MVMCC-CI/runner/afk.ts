// Anti-AFK against vanilla's idle kick (player-idle-timeout=1, the shortest).
// Two clients join at once and stay silent past the timeout:
//   Mvmcc  turns anti-AFK on: it must still be there, and chat afterwards.
//   Idler  leaves it off: the server must kick it for idling. Without this half the
//          test couldn't fail: it proves the server would have kicked an idle client.
import { spawn, type ChildProcess } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { completeLines } from "../lib/events.ts";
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

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
const password = "mvmcc-ci";
/** Idle timeout is 60 s; stay silent well past it. */
const SILENCE_MS = 100_000;

interface Step {
  step: number;
  action: string;
  pass: boolean;
  evidence: { decoded?: string } | null;
}

function scenarios(server: string) {
  return [
    {
      name: "Mvmcc",
      steps: [
        { expect: "status", equals: "play", timeout_ms: 30_000 },
        { anti_afk_ms: 20_000 },
        { wait_ms: SILENCE_MS },
        { send: "still here" },
        { expect: "chat", contains: "still here", timeout_ms: 15_000 },
      ],
    },
    {
      name: "Idler",
      steps: [
        { expect: "status", equals: "play", timeout_ms: 30_000 },
        { expect: "kick", contains: "idle", timeout_ms: SILENCE_MS + 30_000 },
      ],
    },
  ].map((scenario) => ({ ...scenario, server }));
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
  const work = path.join(root, "work", `afk-${VANILLA.protocol}`);
  await prepareRun(work, gamePort, rconPort, password, { "player-idle-timeout": "1" });
  const server = launch(jar, work, []);
  const runs = scenarios(`127.0.0.1:${gamePort}`);
  const results: Record<string, Step[]> = {};
  let clientLog = "";
  let error: string | null = null;
  try {
    await waitUntilDone(server, 90_000);
    await waitForStatus(gamePort);
    const bin = path.join(core, "target", process.platform === "win32" ? "debug/mvmcc-headless.exe" : "debug/mvmcc-headless");
    await Promise.all(
      runs.map(async (run) => {
        const scenarioPath = path.join(work, `${run.name}.json`);
        const eventsPath = path.join(work, `${run.name}.jsonl`);
        const outPath = path.join(work, `${run.name}-out.json`);
        await writeFile(scenarioPath, JSON.stringify({ server: run.server, name: run.name, steps: run.steps }, null, 2));
        await writeFile(eventsPath, "");
        const child = spawn(bin, ["conformance", scenarioPath, "--out", outPath, "--events", eventsPath], {
          stdio: ["ignore", "pipe", "pipe"],
        });
        child.stdout?.on("data", (chunk: Buffer) => (clientLog += `[${run.name}] ${chunk.toString("utf8")}`));
        child.stderr?.on("data", (chunk: Buffer) => (clientLog += `[${run.name}] ${chunk.toString("utf8")}`));
        await waitExit(child, SILENCE_MS + 90_000);
        if (child.exitCode === null) {
          child.kill();
        }
        results[run.name] = completeLines<Step>(await readFile(eventsPath, "utf8").catch(() => ""));
      }),
    );
  } catch (err) {
    error = err instanceof Error ? err.message : String(err);
  } finally {
    await stopServer(server);
  }

  const log = await readFile(path.join(work, "logs", "latest.log"), "utf8").catch(() => "");
  const complete = (name: string) => {
    const run = runs.find((r) => r.name === name);
    const steps = results[name] ?? [];
    return run !== undefined && steps.length === run.steps.length && steps.every((step) => step.pass);
  };
  // Server-side evidence: the idle client was kicked for idling, the other never left
  // before it chatted.
  const idlerKicked = /Idler lost connection: You have been idle for too long/.test(log);
  const mvmccKept = !/Mvmcc lost connection/.test(log.split("<Mvmcc> still here")[0] ?? log);
  const mvmccChat = log.includes("<Mvmcc> still here");
  const pass = error === null && complete("Mvmcc") && complete("Idler") && idlerKicked && mvmccKept && mvmccChat;
  const out = {
    protocol: VANILLA.protocol,
    version: VANILLA.version,
    target: "afk",
    pass,
    error,
    idle_timeout_minutes: 1,
    silence_ms: SILENCE_MS,
    idler_kicked: idlerKicked,
    anti_afk_kept: mvmccKept,
    anti_afk_chat: mvmccChat,
    steps: results,
    client_log: clientLog.slice(-3000),
    server_log_tail: log.split(/\r?\n/).slice(-25),
  };
  const outDir = path.join(root, "results", String(VANILLA.protocol), "afk");
  await mkdir(outDir, { recursive: true });
  await writeFile(path.join(outDir, "results.json"), `${JSON.stringify(out, null, 2)}\n`);
  console.log(`afk pass=${pass} idler_kicked=${idlerKicked} anti_afk_kept=${mvmccKept} chat=${mvmccChat}`);
  if (!pass) {
    console.log(JSON.stringify(out, null, 2));
    process.exitCode = 1;
  }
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
    child.once("exit", (code) => (code === 0 ? resolve() : reject(new Error(`cargo build exited ${code}`))));
  });
}

main().catch((err: unknown) => {
  console.error(err);
  process.exitCode = 1;
});
