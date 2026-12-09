import { spawn, type ChildProcess } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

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
import { waitForStatus } from "../lib/status.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
const sessionPath = process.env.MVMCC_SESSION ?? path.join(core, "session.json");

interface Step {
  action: string;
  pass: boolean;
  evidence: { decoded?: string } | null;
}

async function main(): Promise<void> {
  const java = await javaMajor();
  if (java !== VANILLA.java) {
    throw new Error(`Java ${VANILLA.java} is required, found ${java}`);
  }
  const saved = JSON.parse(await readFile(sessionPath, "utf8")) as { name?: string };
  const name = saved.name ?? "";
  await buildHeadless();
  const jar = await ensureJar(path.join(root, ".cache"));
  const gamePort = await freePort();
  const rconPort = await freePort();
  const work = path.join(root, "work", `account-${VANILLA.protocol}`);
  await prepareRun(work, gamePort, rconPort, "mvmcc-ci", {
    "online-mode": "true",
    "enforce-secure-profile": "true",
    // A real account's server: nothing but this machine may reach it.
    "server-ip": "127.0.0.1",
  });
  const server = launch(jar, work);
  let error: string | null = null;
  let steps: Step[] = [];
  try {
    await waitUntilDone(server, 90_000);
    await waitForStatus(gamePort);
    const scenarioPath = path.join(work, "scenario.json");
    const eventsPath = path.join(work, "events.jsonl");
    const outPath = path.join(work, "conformance.json");
    await writeFile(
      scenarioPath,
      JSON.stringify(
        {
          server: `127.0.0.1:${gamePort}`,
          session: sessionPath,
          steps: [
            { expect: "status", equals: "play", timeout_ms: 30_000 },
            { send: "account hello" },
            { expect: "chat", contains: "account hello", timeout_ms: 10_000 },
            { send: "/me waves from mvmcc" },
            { expect: "chat", contains: "waves from mvmcc", timeout_ms: 10_000 },
          ],
        },
        null,
        2,
      ),
    );
    await writeFile(eventsPath, "");
    const bin = path.join(core, "target", process.platform === "win32" ? "debug/mvmcc-headless.exe" : "debug/mvmcc-headless");
    const headless = spawn(bin, ["conformance", scenarioPath, "--out", outPath, "--events", eventsPath], {
      stdio: ["ignore", "pipe", "pipe"],
    });
    headless.stderr?.on("data", (chunk: Buffer) => {
      process.stderr.write(chunk);
    });
    steps = await readSteps(eventsPath, 5, 45_000);
    if (headless.exitCode === null) {
      headless.kill();
    }
    await waitExit(headless, 5_000);
  } catch (err) {
    error = err instanceof Error ? err.message : String(err);
  } finally {
    await stopServer(server);
  }

  const log = await readFile(path.join(work, "logs", "latest.log"), "utf8").catch(() => "");
  const play = steps.some((step) => step.action === "expect status" && step.pass);
  const chats = steps.filter((step) => step.action === "expect chat");
  const chat = chats.length === 2 && chats.every((step) => step.pass);
  const loggedIn = log.includes(`UUID of player ${name}`) && log.includes("logged in with entity id");
  const secure = log.includes(`<${name}> account hello`) && !log.includes("[Not Secure]");
  const keyAccepted = !log.includes("Failed to validate profile key") && !log.includes("invalid_public_key");
  const pass = error === null && play && loggedIn && chat && secure && keyAccepted;
  const results = {
    protocol: VANILLA.protocol,
    version: VANILLA.version,
    target: "vanilla-account",
    pass,
    name,
    error,
    logged_in: loggedIn,
    secure_chat: secure,
    key_accepted: keyAccepted,
    steps,
    server_log_tail: log.split(/\r?\n/).filter((line) => !line.includes("at ")).slice(-20),
  };
  const outDir = path.join(root, "results", String(VANILLA.protocol), "vanilla");
  await mkdir(outDir, { recursive: true });
  await writeFile(path.join(outDir, "account.json"), `${JSON.stringify(results, null, 2)}\n`);
  console.log(`account pass=${pass} name=${name} play=${play} logged_in=${loggedIn} chat=${chat} secure=${secure}`);
  if (!pass) {
    process.exitCode = 1;
  }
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
