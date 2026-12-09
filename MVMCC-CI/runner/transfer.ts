import { spawn, type ChildProcess } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { startTransfer } from "../mock-transfer/server.ts";
import { completeLines } from "../lib/events.ts";
import { VANILLA } from "../servers/vanilla.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");

interface Step {
  action: string;
  pass: boolean;
  evidence: { decoded?: string } | null;
}

async function main(): Promise<void> {
  await buildHeadless();
  const mock = await startTransfer();
  const work = path.join(root, "work", `transfer-${VANILLA.protocol}`);
  await mkdir(work, { recursive: true });
  let steps: Step[] = [];
  let error: string | null = null;
  try {
    const scenarioPath = path.join(work, "scenario.json");
    const eventsPath = path.join(work, "events.jsonl");
    const outPath = path.join(work, "conformance.json");
    await writeFile(
      scenarioPath,
      JSON.stringify(
        {
          server: `127.0.0.1:${mock.port}`,
          name: "Mvmcc",
          steps: [
            { expect: "status", equals: "play", timeout_ms: 15_000 },
            { expect: "status", equals: "configuration", timeout_ms: 10_000 },
            { expect: "status", equals: "play", timeout_ms: 10_000 },
          ],
        },
        null,
        2,
      ),
    );
    await writeFile(eventsPath, "");
    const bin = path.join(
      core,
      "target",
      process.platform === "win32" ? "debug/mvmcc-headless.exe" : "debug/mvmcc-headless",
    );
    const headless = spawn(bin, ["conformance", scenarioPath, "--out", outPath, "--events", eventsPath], {
      stdio: ["ignore", "pipe", "pipe"],
    });
    headless.stderr?.on("data", (chunk: Buffer) => process.stderr.write(chunk));
    steps = await readSteps(eventsPath, 3, 20_000);
    if (headless.exitCode === null) {
      headless.kill();
    }
    await waitExit(headless, 5_000);
  } catch (err) {
    error = err instanceof Error ? err.message : String(err);
  } finally {
    await mock.close();
  }

  const byWhere = (where: string) => mock.replies.find((reply) => reply.where === where);
  const stored = byWhere("origin-config")?.payload === "hop-ok";
  const carried = byWhere("next-login")?.payload === "hop-ok";
  const reconfigured = byWhere("next-reconfigure")?.payload === "hop-ok";
  const emptyFirst = byWhere("origin-login")?.payload === null;
  const plays = steps.filter((step) => step.action === "expect status" && step.pass).length;
  const pass = error === null && plays === 3 && emptyFirst && stored && carried && reconfigured;
  const results = {
    protocol: VANILLA.protocol,
    version: VANILLA.version,
    target: "transfer",
    pass,
    error,
    replies: mock.replies,
    steps,
  };
  const outDir = path.join(root, "results", String(VANILLA.protocol), "vanilla");
  await mkdir(outDir, { recursive: true });
  await writeFile(path.join(outDir, "transfer.json"), `${JSON.stringify(results, null, 2)}\n`);
  console.log(
    `transfer pass=${pass} empty=${emptyFirst} stored=${stored} carried=${carried} reconfigured=${reconfigured} plays=${plays}`,
  );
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
    await new Promise((resolve) => setTimeout(resolve, 100));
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
