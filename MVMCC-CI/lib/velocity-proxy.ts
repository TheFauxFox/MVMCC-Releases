// Configuring, watching and stopping the Velocity proxy under test.
import type { ChildProcess } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";

/** The modern-forwarding secret shared with the test backends; nothing real. */
export const FORWARDING_SECRET = "mvmcc-velocity-secret";

export async function writeProxy(dir: string, proxyPort: number, lobbyPort: number, survivalPort: number): Promise<void> {
  await mkdir(dir, { recursive: true });
  await writeFile(path.join(dir, "forwarding.secret"), FORWARDING_SECRET);
  await writeFile(path.join(dir, "velocity.toml"), velocityToml(proxyPort, lobbyPort, survivalPort));
}

export function velocityToml(proxyPort: number, lobbyPort: number, survivalPort: number): string {
  return `config-version = "2.9"
bind = "127.0.0.1:${proxyPort}"
motd = "mvmcc-ci"
show-max-players = 20
online-mode = true
force-key-authentication = false
prevent-client-proxy-connections = false
player-info-forwarding-mode = "modern"
forwarding-secret-file = "forwarding.secret"
announce-forge = false
kick-existing-players = false
sample-players-in-ping = false
enable-player-address-logging = true

[ping-passthrough]
version = false
players = false
description = false
favicon = false
modinfo = false

[packet-limiter]
interval = 7
packets-per-second = -1
bytes-per-second = -1
decompressed-bytes-per-second = 5242880

[servers]
lobby = "127.0.0.1:${lobbyPort}"
survival = "127.0.0.1:${survivalPort}"
try = ["lobby"]

[forced-hosts]

[advanced]
compression-threshold = 256
compression-level = -1
login-ratelimit = 0
connection-timeout = 5000
read-timeout = 30000
haproxy-protocol = false
tcp-fast-open = false
bungee-plugin-message-channel = true
show-ping-requests = false
failover-on-unexpected-server-disconnect = true
announce-proxy-commands = true
log-command-executions = true
log-player-connections = true
accepts-transfers = false
enable-reuse-port = false
command-rate-limit = 0
forward-commands-if-rate-limited = true
kick-after-rate-limited-commands = 0
tab-complete-rate-limit = 0
kick-after-rate-limited-tab-completes = 0

[query]
enabled = false
port = ${proxyPort}
map = "Velocity"
show-plugins = false
`;
}

export function lineWith(log: string, text: string): string | null {
  return log.split(/\r?\n/).find((line) => line.includes(text)) ?? null;
}

export function waitForLog(child: ChildProcess, needle: string, timeoutMs: number): Promise<void> {
  return new Promise((resolve, reject) => {
    let log = "";
    const timer = setTimeout(() => {
      reject(new Error(`velocity did not log "${needle}" within ${timeoutMs}ms\n${log.slice(-2000)}`));
    }, timeoutMs);
    const onData = (chunk: Buffer) => {
      log += chunk.toString("utf8");
      if (log.includes(needle)) {
        clearTimeout(timer);
        resolve();
      }
    };
    child.stdout?.on("data", onData);
    child.stderr?.on("data", onData);
    child.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`velocity exited ${code} before ${needle}\n${log.slice(-2000)}`));
    });
  });
}

export async function stopProxy(child: ChildProcess): Promise<void> {
  if (child.exitCode !== null || child.killed) {
    return;
  }
  child.stdin?.write("shutdown\n");
  await new Promise<void>((resolve) => {
    const timer = setTimeout(() => {
      child.kill();
      resolve();
    }, 15_000);
    child.once("exit", () => {
      clearTimeout(timer);
      resolve();
    });
  });
}

export async function logTail(dir: string): Promise<string> {
  const text = await readFile(path.join(dir, "logs", "latest.log"), "utf8").catch(() => "");
  // Warnings, errors and exception headers from the whole log (stack frames dropped),
  // then the last lines: a long stack trace would otherwise push the cause out.
  const notable = text
    .split(/\r?\n/)
    .filter((line) => /WARN|ERROR|Exception|Caused by|disconnect/i.test(line) && !/^\s+at /.test(line))
    .slice(-40)
    .join("\n");
  return `${notable}\n--- tail ---\n${text.slice(-1500)}`;
}
