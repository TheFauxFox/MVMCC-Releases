/**
 * Signed commands on a secure server: `/me` and `/msg` must be accepted, and chat must
 * still work afterwards, as commands and chat share one message chain. An unsigned
 * `/me` is sent too and must be refused, as proof that the server is checking.
 */
import { spawn } from "node:child_process";
import { readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";

import { startMock } from "../mock-services/server.ts";
import { VANILLA, freePort, launch, prepareRun, stopServer, waitUntilDone } from "../servers/vanilla.ts";
import { discoveryJvm } from "./auth-jvm.ts";
import { waitForStatus } from "./status.ts";

const name = "Mvmcc";

/** Conformance steps; `tag` keeps each server's lines apart. */
export function commandSteps(tag: string): object[] {
  return [
    { send: `/me ${tag} unsigned me`, signature: "unsigned" },
    { expect_none: "chat", contains: `${tag} unsigned me`, for_ms: 2_000 },
    { send: `/me ${tag} signed me` },
    { expect: "chat", contains: `${tag} signed me`, timeout_ms: 15_000 },
    { send: `/msg ${name} ${tag} signed whisper` },
    { expect: "chat", contains: `${tag} signed whisper`, timeout_ms: 15_000 },
    { send: `${tag} chat after commands` },
    { expect: "chat", contains: `${tag} chat after commands`, timeout_ms: 15_000 },
  ];
}

export interface CommandEvidence {
  pass: boolean;
  me: string | null;
  chat: string | null;
  unsigned_ran: boolean;
}

/** What the server's own log says about the lines of `commandSteps(tag)`. */
export function commandsInLog(log: string, tag: string): CommandEvidence {
  const lines = log.split(/\r?\n/);
  const find = (text: string) => lines.find((line) => line.includes(text)) ?? null;
  const me = find(`* ${name} ${tag} signed me`);
  const chat = find(`<${name}> ${tag} chat after commands`);
  // The unsigned command must not have run.
  const unsigned_ran = find(`* ${name} ${tag} unsigned me`) !== null;
  const secure = (line: string | null) => line !== null && !line.includes("[Not Secure]");
  return { pass: secure(me) && secure(chat) && !unsigned_ran, me, chat, unsigned_ran };
}

export interface DirectRun {
  pass: boolean;
  error: string | null;
  evidence: CommandEvidence;
  steps: { action: string; pass: boolean }[];
  client_log: string;
  server_log_tail: string[];
}

/** Starts `jar` in online mode against mock services and runs the command steps. */
export async function runDirectCommands(jar: string, work: string, headlessBin: string): Promise<DirectRun> {
  const mock = await startMock();
  const gamePort = await freePort();
  const rconPort = await freePort();
  await rm(path.join(work, "logs"), { recursive: true, force: true });
  await prepareRun(work, gamePort, rconPort, "mvmcc-ci", {
    "online-mode": "true",
    "enforce-secure-profile": "true",
  });
  const server = launch(jar, work, discoveryJvm(mock.discoveryUrl));
  const steps = [{ expect: "status", equals: "play", timeout_ms: 20_000 }, ...commandSteps("direct")];
  const scenarioPath = path.join(work, "commands.json");
  const outPath = path.join(work, "commands-out.json");
  let report: { pass: boolean; steps: DirectRun["steps"] } = { pass: false, steps: [] };
  let clientLog = "";
  let error: string | null = null;
  try {
    await writeFile(
      scenarioPath,
      JSON.stringify({ server: `127.0.0.1:${gamePort}`, name, services: mock.origin, steps }, null, 2),
    );
    await rm(outPath, { force: true });
    await waitUntilDone(server, 180_000);
    await waitForStatus(gamePort, 20_000, VANILLA.protocol);
    const client = spawn(headlessBin, ["conformance", scenarioPath, "--out", outPath], {
      stdio: ["ignore", "pipe", "pipe"],
      timeout: 90_000,
    });
    client.stdout?.on("data", (chunk: Buffer) => {
      clientLog += chunk.toString("utf8");
    });
    client.stderr?.on("data", (chunk: Buffer) => {
      clientLog += chunk.toString("utf8");
    });
    await new Promise((resolve, reject) => {
      client.once("error", reject);
      client.once("exit", resolve);
    });
    report = JSON.parse(await readFile(outPath, "utf8")) as typeof report;
  } catch (err) {
    error = err instanceof Error ? err.message : String(err);
  } finally {
    await stopServer(server);
    await mock.close();
  }
  const log = await readFile(path.join(work, "logs", "latest.log"), "utf8").catch(() => "");
  const evidence = commandsInLog(log, "direct");
  return {
    pass: error === null && report.pass && report.steps.length === steps.length && evidence.pass,
    error,
    evidence,
    steps: report.steps,
    client_log: clientLog.slice(-2500),
    server_log_tail: log.split(/\r?\n/).slice(-30),
  };
}
