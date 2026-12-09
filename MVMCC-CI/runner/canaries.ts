import { spawn, type ChildProcess } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { startMock } from "../mock-services/server.ts";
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
import { waitForStatus } from "../lib/status.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
const password = "mvmcc-ci";
const name = "Mvmcc";

const faults = [
  "swapped-packet-id",
  "corrupted-signature",
  "wrong-ack",
  "bad-varint",
  "skipped-keepalive",
] as const;

const signingFaults = ["corrupted-signature", "wrong-ack"] as const;

interface ReportStep {
  action: string;
  pass: boolean;
}

interface Canary {
  fault: string;
  exit: number | null;
  joined: boolean;
  client_pass: boolean | null;
  caught: boolean;
  /** Server log line that proved the rejection (online canaries only). */
  evidence?: string | null;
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
  const work = path.join(root, "work", `canaries-${VANILLA.protocol}`);
  await prepareRun(work, gamePort, rconPort, password);
  const server = launch(jar, work);
  const rows: Canary[] = [];
  try {
    await waitUntilDone(server, 90_000);
    // Core asks the version first, and speaks the newest if nothing answers yet.
    await waitForStatus(gamePort);
    for (const fault of faults) {
      rows.push(await runFault(work, gamePort, fault));
      console.log(`${fault} caught=${rows[rows.length - 1]?.caught}`);
    }
  } finally {
    await stopServer(server);
  }

  const onlineRows = await runOnlineSigningCanaries(jar, work);
  rows.push(...onlineRows);
  const pass =
    rows.length === faults.length + signingFaults.length && rows.every((row) => row.caught);
  const outDir = path.join(root, "results", String(VANILLA.protocol), "vanilla");
  await mkdir(outDir, { recursive: true });
  await writeFile(
    path.join(outDir, "canaries.json"),
    `${JSON.stringify(
      {
        protocol: VANILLA.protocol,
        target: "vanilla",
        pass,
        java,
        ports: { game: gamePort, rcon: rconPort },
        faults: rows,
        online_signing: onlineRows,
      },
      null,
      2,
    )}\n`,
  );
  console.log(`canaries pass=${pass}`);
  if (!pass) {
    process.exitCode = 1;
  }
}

async function runFault(work: string, gamePort: number, fault: (typeof faults)[number]): Promise<Canary> {
  const scenarioPath = path.join(work, `${fault}.json`);
  const outPath = path.join(work, `${fault}-results.json`);
  await writeFile(scenarioPath, JSON.stringify(scenario(gamePort, fault), null, 2));
  const bin = path.join(core, "target", process.platform === "win32" ? "debug/mvmcc-headless.exe" : "debug/mvmcc-headless");
  const child = spawn(bin, ["conformance", scenarioPath, "--out", outPath, "--fault", fault], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  let log = "";
  child.stdout?.on("data", (chunk: Buffer) => {
    log += chunk.toString("utf8");
  });
  child.stderr?.on("data", (chunk: Buffer) => {
    log += chunk.toString("utf8");
  });
  const exit = await exitCode(child);
  let report: { pass?: boolean; steps?: ReportStep[] } = {};
  try {
    report = JSON.parse(await readFile(outPath, "utf8")) as { pass?: boolean; steps?: ReportStep[] };
  } catch {
    report = {};
  }
  const steps = report.steps ?? [];
  const joined = steps.some((step) => step.action === "expect status" && step.pass);
  const clientPass = report.pass === true;
  const laterFailed = steps.some((step) => step.pass === false);
  const caught = exit === 1 && joined && !clientPass && laterFailed;
  return {
    fault,
    exit,
    joined,
    client_pass: report.pass ?? null,
    caught,
    error: caught ? null : log.slice(-500),
  };
}

function scenario(port: number, fault: (typeof faults)[number]) {
  const steps: Record<string, unknown>[] = [{ expect: "status", equals: "play", timeout_ms: 20_000 }];
  if (fault === "skipped-keepalive") {
    steps.push({ wait_ms: 45_000 });
  } else {
    steps.push({ send: "canary" }, { expect: "chat", contains: "canary", timeout_ms: 15_000 });
  }
  return { server: `127.0.0.1:${port}`, name, steps };
}

async function runOnlineSigningCanaries(jar: string, parentWork: string): Promise<Canary[]> {
  const mock = await startMock();
  const gamePort = await freePort();
  const rconPort = await freePort();
  const work = path.join(parentWork, "online-canaries");
  await prepareRun(work, gamePort, rconPort, password, {
    "online-mode": "true",
    "enforce-secure-profile": "true",
  });
  const server = launch(jar, work, [`-Dminecraft.api.discovery.host=${mock.discoveryUrl}`]);
  const rows: Canary[] = [];
  try {
    await waitUntilDone(server, 90_000);
    // Core asks the version first, and speaks the newest if nothing answers yet.
    await waitForStatus(gamePort);
    for (const fault of signingFaults) {
      rows.push(await runOnlineFault(work, gamePort, mock.origin, fault));
      console.log(`online ${fault} caught=${rows[rows.length - 1]?.caught}`);
    }
  } finally {
    await stopServer(server);
    await mock.close();
  }
  return rows;
}

/** Server log lines that prove the server rejected the faulted message for the right reason. */
const ONLINE_EVIDENCE: Record<(typeof signingFaults)[number], string[]> = {
  "corrupted-signature": ["Chat had an invalid signature"],
  "wrong-ack": ["Chat message validation failure", "Advanced last seen window"],
};

async function serverLog(work: string): Promise<string> {
  return readFile(path.join(work, "logs", "latest.log"), "utf8").catch(() => "");
}

async function runOnlineFault(
  work: string,
  gamePort: number,
  services: string,
  fault: (typeof signingFaults)[number],
): Promise<Canary> {
  const scenarioPath = path.join(work, `online-${fault}.json`);
  const outPath = path.join(work, `online-${fault}-results.json`);
  // A correct client would see its own message broadcast. The fault must stop that,
  // so the `expect chat` step is what the client fails on.
  const text = fault === "wrong-ack" ? "canary-ack" : "canary-sig";
  const steps: Record<string, unknown>[] = [
    { expect: "status", equals: "play", timeout_ms: 25_000 },
    { send: text },
    { expect: "chat", contains: text, timeout_ms: 10_000 },
  ];
  await writeFile(
    scenarioPath,
    JSON.stringify({ server: `127.0.0.1:${gamePort}`, name, services, steps }, null, 2),
  );
  const logStart = (await serverLog(work)).length;
  const bin = path.join(core, "target", process.platform === "win32" ? "debug/mvmcc-headless.exe" : "debug/mvmcc-headless");
  const child = spawn(bin, ["conformance", scenarioPath, "--out", outPath, "--fault", fault], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  let log = "";
  child.stdout?.on("data", (chunk: Buffer) => {
    log += chunk.toString("utf8");
  });
  child.stderr?.on("data", (chunk: Buffer) => {
    log += chunk.toString("utf8");
  });
  const exit = await exitCode(child);
  let report: { pass?: boolean; steps?: ReportStep[] } = {};
  try {
    report = JSON.parse(await readFile(outPath, "utf8")) as { pass?: boolean; steps?: ReportStep[] };
  } catch {
    report = {};
  }
  // Only this client's slice of the shared server log.
  const serverSlice = (await serverLog(work)).slice(logStart);
  const evidence = ONLINE_EVIDENCE[fault].find((line) => serverSlice.includes(line)) ?? null;
  const broadcast = serverSlice.includes(`<${name}> ${text}`);
  const stepsDone = report.steps ?? [];
  const joined = stepsDone.some((step) => step.action === "expect status" && step.pass);
  const clientPass = report.pass === true;
  const laterFailed = stepsDone.some((step) => step.pass === false);
  // Caught = joined, the client failed a later step and exited 1 on its own (not a timeout),
  // the message was not broadcast, and the server logged the specific rejection.
  const caught = exit === 1 && joined && !clientPass && laterFailed && !broadcast && evidence !== null;
  return {
    fault: `online:${fault}`,
    exit,
    joined,
    client_pass: report.pass ?? null,
    caught,
    evidence,
    error: caught
      ? null
      : `${broadcast ? "message was broadcast; " : ""}${evidence ? "" : "no server rejection logged; "}${log.slice(-400)}`,
  };
}

/** Exit code for a client that hung and was killed. Never counts as a caught fault. */
const TIMED_OUT = 124;

function exitCode(child: ChildProcess): Promise<number> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      child.kill();
      resolve(TIMED_OUT);
    }, 90_000);
    child.once("error", (err) => {
      clearTimeout(timer);
      reject(err);
    });
    child.once("exit", (code) => {
      clearTimeout(timer);
      // Killed by a signal: not a clean failure either.
      resolve(code ?? 128);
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
