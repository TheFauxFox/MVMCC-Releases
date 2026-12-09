// Load test: N offline clients (default 100) in ONE mvmcc-headless process against the newest
// vanilla server. Budgets:
//   - baseline process memory (runtime up, nothing connected) <= 50 MB
//   - memory per idle connection after login <= 2 MB
//   - idle CPU low: under 10 % of one core (owner's cap), averaged over a quiet window
//   - every client still in play at the end, and the server saw every one join
//
// The client is a RELEASE build, because that is what ships. Memory and CPU are read from
// outside by the operating system (Get-Process), so they are what Task Manager would show.
// Working set is the figure the budget is held to; private bytes are reported next to it.
//
//   npm run load                       100 clients, 30 s idle window
//   MVMCC_LOAD_COUNT=50 npm run load   another count (at most 999)
//   MVMCC_LOAD_IDLE_MS=10000 npm run load
import { execFile, spawn, type ChildProcess } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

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

const run = promisify(execFile);
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
const password = "mvmcc-ci";

const COUNT = Number(process.env.MVMCC_LOAD_COUNT ?? 100);
const IDLE_MS = Number(process.env.MVMCC_LOAD_IDLE_MS ?? 30_000);
const SETTLE_MS = 5_000;
const MB = 1024 * 1024;

const BUDGET = {
  baseline_mb: 50,
  per_connection_mb: 2,
  idle_cpu_percent: 10,
};

interface Sample {
  working_set: number;
  private_bytes: number;
  cpu_seconds: number;
  at: number;
}

interface Counts {
  event: string;
  count: number;
  joined: number;
  alive: number;
  ended: number;
  lost: number;
  never_joined: number;
  timed_out?: boolean;
}

async function sample(pid: number): Promise<Sample> {
  if (process.platform !== "win32") {
    throw new Error("the load test reads process figures with Get-Process: Windows only");
  }
  const script = `$p = Get-Process -Id ${pid}; "$($p.WorkingSet64) $($p.PrivateMemorySize64) $($p.TotalProcessorTime.TotalSeconds)"`;
  const { stdout } = await run("powershell", ["-NoProfile", "-NonInteractive", "-Command", script]);
  const [working, privateBytes, cpu] = stdout.trim().split(/\s+/).map(Number);
  if (![working, privateBytes, cpu].every(Number.isFinite)) {
    throw new Error(`unreadable process figures: ${stdout}`);
  }
  return { working_set: working!, private_bytes: privateBytes!, cpu_seconds: cpu!, at: Date.now() };
}

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** The headless process, its JSON lines, and a way to wait for the next one of a kind. */
class Client {
  readonly child: ChildProcess;
  readonly lines: Record<string, unknown>[] = [];
  log = "";
  private buffer = "";
  private waiters: { event: string; resolve: (line: Record<string, unknown>) => void }[] = [];

  constructor(bin: string, args: string[]) {
    this.child = spawn(bin, args, { stdio: ["pipe", "pipe", "pipe"] });
    this.child.stdout?.on("data", (chunk: Buffer) => this.onData(chunk.toString("utf8")));
    this.child.stderr?.on("data", (chunk: Buffer) => (this.log += chunk.toString("utf8")));
  }

  private onData(text: string): void {
    this.buffer += text;
    let at: number;
    while ((at = this.buffer.indexOf("\n")) >= 0) {
      const line = this.buffer.slice(0, at).trim();
      this.buffer = this.buffer.slice(at + 1);
      if (!line) {
        continue;
      }
      try {
        const parsed = JSON.parse(line) as Record<string, unknown>;
        this.lines.push(parsed);
        this.waiters = this.waiters.filter((waiter) => {
          if (waiter.event === parsed.event) {
            waiter.resolve(parsed);
            return false;
          }
          return true;
        });
      } catch {
        this.log += `${line}\n`;
      }
    }
  }

  next<T>(event: string, timeoutMs: number): Promise<T> {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`no "${event}" line from the client in ${timeoutMs} ms`)), timeoutMs);
      this.waiters.push({
        event,
        resolve: (line) => {
          clearTimeout(timer);
          resolve(line as T);
        },
      });
    });
  }

  send(line: string): void {
    this.child.stdin?.write(`${line}\n`);
  }
}

function build(): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn(
      "cargo",
      ["build", "--release", "-p", "mvmcc-headless", "--manifest-path", path.join(core, "Cargo.toml")],
      { stdio: "inherit" },
    );
    child.once("error", reject);
    child.once("exit", (code) => (code === 0 ? resolve() : reject(new Error(`cargo build exited ${code}`))));
  });
}

const mb = (bytes: number) => Math.round((bytes / MB) * 100) / 100;

async function main(): Promise<void> {
  if (!Number.isInteger(COUNT) || COUNT < 1 || COUNT > 999) {
    throw new Error(`MVMCC_LOAD_COUNT must be 1 to 999, got ${process.env.MVMCC_LOAD_COUNT}`);
  }
  const java = await javaMajor();
  if (java !== VANILLA.java) {
    throw new Error(`Java ${VANILLA.java} is required, found ${java}`);
  }
  await build();
  const bin = path.join(core, "target", "release", process.platform === "win32" ? "mvmcc-headless.exe" : "mvmcc-headless");
  const jar = await ensureJar(path.join(root, ".cache"));
  const gamePort = await freePort();
  const rconPort = await freePort();
  const work = path.join(root, "work", `load-${VANILLA.protocol}`);
  // Room for everyone, and no idle kick in the way.
  await prepareRun(work, gamePort, rconPort, password, {
    "max-players": String(COUNT + 20),
    "player-idle-timeout": "0",
  });
  const server = launch(jar, work, []);
  let client: Client | undefined;
  let error: string | null = null;
  const samples: Record<string, Sample> = {};
  let joined: Counts | undefined;
  let before: Counts | undefined;
  let done: Counts | undefined;
  try {
    await waitUntilDone(server, 180_000);
    await waitForStatus(gamePort);
    client = new Client(bin, ["load", "--server", `127.0.0.1:${gamePort}`, "--count", String(COUNT), "--stagger-ms", "50"]);
    await client.next("ready", 30_000);
    await sleep(2_000);
    samples.baseline = await sample(client.child.pid!);

    client.send("go");
    joined = await client.next<Counts>("all_joined", 180_000);
    samples.joined = await sample(client.child.pid!);
    await sleep(SETTLE_MS);
    samples.settled = await sample(client.child.pid!);

    // The quiet window: nothing typed, nothing sent, only keep-alives.
    await sleep(IDLE_MS);
    samples.idle_end = await sample(client.child.pid!);

    client.send("report");
    before = await client.next<Counts>("report", 15_000);
    client.send("quit");
    done = await client.next<Counts>("done", 60_000);
  } catch (err) {
    error = err instanceof Error ? err.message : String(err);
  } finally {
    if (client && client.child.exitCode === null) {
      client.child.kill();
    }
    await stopServer(server);
  }

  const log = await readFile(path.join(work, "logs", "latest.log"), "utf8").catch(() => "");
  const serverJoins = new Set([...log.matchAll(/(Load\d{3}) joined the game/g)].map((match) => match[1])).size;

  const baseline = samples.baseline;
  const settled = samples.settled;
  const idleStart = samples.settled;
  const idleEnd = samples.idle_end;
  const joinedCount = joined?.joined ?? 0;
  const perConnection = baseline && settled && joinedCount > 0 ? (settled.working_set - baseline.working_set) / joinedCount : null;
  const perConnectionPrivate =
    baseline && settled && joinedCount > 0 ? (settled.private_bytes - baseline.private_bytes) / joinedCount : null;
  const idleCpu =
    idleStart && idleEnd && idleEnd.at > idleStart.at
      ? ((idleEnd.cpu_seconds - idleStart.cpu_seconds) / ((idleEnd.at - idleStart.at) / 1000)) * 100
      : null;

  const checks = {
    baseline_within_budget: baseline !== undefined && baseline.working_set <= BUDGET.baseline_mb * MB,
    per_connection_within_budget: perConnection !== null && perConnection <= BUDGET.per_connection_mb * MB,
    idle_cpu_within_budget: idleCpu !== null && idleCpu < BUDGET.idle_cpu_percent,
    all_joined: joined !== undefined && joined.joined === COUNT && joined.never_joined === 0 && joined.timed_out !== true,
    none_lost_while_idle: before !== undefined && before.alive === COUNT && before.lost === 0,
    server_saw_every_join: serverJoins === COUNT,
  };
  const pass = error === null && Object.values(checks).every(Boolean);

  const out = {
    protocol: VANILLA.protocol,
    version: VANILLA.version,
    target: "load",
    pass,
    error,
    build: "release",
    connections: COUNT,
    budget: BUDGET,
    checks,
    figures: {
      baseline_mb: baseline ? mb(baseline.working_set) : null,
      joined_mb: samples.joined ? mb(samples.joined.working_set) : null,
      settled_mb: settled ? mb(settled.working_set) : null,
      per_connection_mb: perConnection !== null ? mb(perConnection) : null,
      baseline_private_mb: baseline ? mb(baseline.private_bytes) : null,
      settled_private_mb: settled ? mb(settled.private_bytes) : null,
      per_connection_private_mb: perConnectionPrivate !== null ? mb(perConnectionPrivate) : null,
      idle_cpu_percent: idleCpu !== null ? Math.round(idleCpu * 1000) / 1000 : null,
      idle_window_s: idleStart && idleEnd ? Math.round((idleEnd.at - idleStart.at) / 100) / 10 : null,
      server_joins_seen: serverJoins,
    },
    counts: { all_joined: joined, before_quit: before, done },
    client_log: client?.log.slice(-3000) ?? "",
    server_log_tail: log.split(/\r?\n/).slice(-15),
  };
  const outDir = path.join(root, "results", String(VANILLA.protocol), "load");
  await mkdir(outDir, { recursive: true });
  await writeFile(path.join(outDir, "results.json"), `${JSON.stringify(out, null, 2)}\n`);
  console.log(`load pass=${pass} connections=${COUNT}`);
  console.log(JSON.stringify({ figures: out.figures, checks, error }, null, 2));
  if (!pass) {
    console.log(JSON.stringify(out, null, 2));
    process.exitCode = 1;
  }
}

main().catch((err: unknown) => {
  console.error(err);
  process.exitCode = 1;
});
