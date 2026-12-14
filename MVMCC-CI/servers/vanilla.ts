import { createHash } from "node:crypto";
import { spawn, type ChildProcess } from "node:child_process";
import { readFileSync } from "node:fs";
import { createServer } from "node:net";
import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const VANILLA_26_3 = {
  version: "26.3",
  protocol: 777,
  java: 25,
  sha1: "33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c",
  url: "https://piston-data.mojang.com/v1/objects/33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c/server.jar",
};

export interface Release {
  version: string;
  protocol: number;
  java: number;
  sha1: string;
  url: string;
}

interface Index {
  protocols: { protocol: number; versions: string[]; java: number; server_jar_sha1: string }[];
}

export const CORE =
  process.env.MVMCC_CORE ?? path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..", "MVMCC-Core");

export function jarUrl(sha1: string): string {
  return `https://piston-data.mojang.com/v1/objects/${sha1}/server.jar`;
}

/** The newest release in Core's data, or the one `MVMCC_VANILLA_VERSION` names. */
function newestRelease(): Release {
  const index = JSON.parse(readFileSync(path.join(CORE, "protocol-data", "index.json"), "utf8")) as Index;
  const newest = index.protocols.reduce((a, b) => (b.protocol > a.protocol ? b : a));
  const version = process.env.MVMCC_VANILLA_VERSION ?? newest.versions.at(-1)!;
  // A release being added has no data yet: protocol 0, and the caller says the rest.
  const entry = index.protocols.find((item) => item.versions.includes(version));
  const sha1 = process.env.MVMCC_VANILLA_SHA1 ?? entry?.server_jar_sha1 ?? newest.server_jar_sha1;
  return {
    version,
    protocol: entry?.protocol ?? 0,
    java: Number(process.env.MVMCC_JAVA ?? entry?.java ?? newest.java),
    sha1,
    url: process.env.MVMCC_VANILLA_URL ?? jarUrl(sha1),
  };
}

/**
 * What the newest-version suite (vanilla, canaries, online, afk, transfer) runs against:
 * the newest release, or the one named on the command line.
 */
export const VANILLA = process.argv.includes(VANILLA_26_3.version) ? VANILLA_26_3 : newestRelease();

export async function javaMajor(): Promise<number> {
  const text = await runForText("java", ["-version"]);
  const match = /version "(\d+)/.exec(text);
  if (!match) {
    throw new Error(`could not read java version from: ${text}`);
  }
  return Number(match[1]);
}

export function ensureJar(cacheDir: string): Promise<string> {
  return fetchJar(cacheDir, VANILLA);
}

/** The release's server jar from the cache, downloaded if missing, always hash-checked. */
export async function fetchJar(cacheDir: string, release: Pick<Release, "version" | "sha1" | "url">): Promise<string> {
  await mkdir(cacheDir, { recursive: true });
  const jar = path.join(cacheDir, `vanilla-${release.version}.jar`);
  try {
    const existing = await readFile(jar);
    if (sha1(existing) === release.sha1) {
      return jar;
    }
  } catch {
    // download below
  }
  const response = await fetch(release.url);
  if (!response.ok) {
    throw new Error(`jar download ${response.status}`);
  }
  const bytes = Buffer.from(await response.arrayBuffer());
  const digest = sha1(bytes);
  if (digest !== release.sha1) {
    throw new Error(`jar sha1 ${digest}, expected ${release.sha1}`);
  }
  await writeFile(jar, bytes);
  return jar;
}

export async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      server.close(() => resolve(port));
    });
  });
}

export async function prepareRun(
  dir: string,
  gamePort: number,
  rconPort: number,
  password: string,
  extra: Record<string, string> = {},
): Promise<void> {
  await mkdir(dir, { recursive: true });
  // A world kept between runs keeps the player too: one that died stays dead, and
  // can't chat. Peaceful, so nothing kills it while a test is waiting either.
  await rm(path.join(dir, "world"), { recursive: true, force: true });
  await writeFile(path.join(dir, "eula.txt"), "eula=true\n");
  const properties = new Map<string, string>([
    ["server-ip", "127.0.0.1"],
    ["server-port", String(gamePort)],
    ["online-mode", "false"],
    ["white-list", "false"],
    ["enforce-whitelist", "false"],
    ["enable-rcon", "true"],
    ["rcon.port", String(rconPort)],
    ["rcon.password", password],
    ["motd", "mvmcc-ci"],
    ["enforce-secure-profile", "false"],
    ["pause-when-empty-seconds", "0"],
    ["spawn-protection", "0"],
    ["difficulty", "peaceful"],
    ["view-distance", "2"],
    ["simulation-distance", "2"],
    ["generate-structures", "false"],
    ["sync-chunk-writes", "false"],
  ]);
  for (const [key, value] of Object.entries(extra)) {
    properties.set(key, value);
  }
  const text = [...properties.entries()].map(([key, value]) => `${key}=${value}`).join("\n");
  await writeFile(path.join(dir, "server.properties"), `${text}\n`);
}

export function launch(jar: string, dir: string, jvm: string[] = []): ChildProcess {
  return spawn("java", [...jvm, "-Xmx1G", "-jar", jar, "nogui"], {
    cwd: dir,
    stdio: ["pipe", "pipe", "pipe"],
  });
}

export function waitUntilDone(child: ChildProcess, timeoutMs: number): Promise<void> {
  return new Promise((resolve, reject) => {
    let log = "";
    const timer = setTimeout(() => {
      reject(new Error(`server did not open RCON within ${timeoutMs}ms\n${log.slice(-2000)}`));
    }, timeoutMs);
    const onData = (chunk: Buffer) => {
      log += chunk.toString("utf8");
      if (log.includes("RCON running on")) {
        clearTimeout(timer);
        resolve();
      }
    };
    child.stdout?.on("data", onData);
    child.stderr?.on("data", onData);
    child.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`server exited ${code} before Done\n${log.slice(-2000)}`));
    });
  });
}

export async function stopServer(child: ChildProcess): Promise<void> {
  if (child.exitCode !== null || child.killed) {
    return;
  }
  child.stdin?.write("stop\n");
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

function sha1(bytes: Buffer): string {
  return createHash("sha1").update(bytes).digest("hex");
}

function runForText(command: string, args: string[]): Promise<string> {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: ["ignore", "pipe", "pipe"] });
    let text = "";
    child.stdout?.on("data", (chunk: Buffer) => {
      text += chunk.toString("utf8");
    });
    child.stderr?.on("data", (chunk: Buffer) => {
      text += chunk.toString("utf8");
    });
    child.once("error", reject);
    child.once("exit", (code) => {
      if (code === 0 || text.includes("version")) {
        resolve(text);
        return;
      }
      reject(new Error(`${command} exited ${code}: ${text}`));
    });
  });
}
