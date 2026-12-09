import { createHash } from "node:crypto";
import { appendFileSync } from "node:fs";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const userAgent = "mvmcc-ci/0.1 (https://github.com/mvmcc)";

export interface JarPin {
  version: string;
  sha1?: string;
  sha256?: string;
  url: string;
  build?: number;
  loader?: string;
  installer?: string;
}

export interface UpstreamSet {
  vanilla: { version: string; sha1: string; url: string };
  paper: { version: string; build: number; sha256: string; url: string } | null;
  fabric: { version: string; loader: string; installer: string; sha256: string; url: string } | null;
  velocity: { version: string; build: number; sha256: string; url: string } | null;
}

const order = ["vanilla", "paper", "fabric", "velocity", "velocity-fabric"] as const;

export function changedTargets(seen: UpstreamSet, live: UpstreamSet, force: boolean): string[] {
  const vanillaChanged = seen.vanilla.version !== live.vanilla.version || seen.vanilla.sha1 !== live.vanilla.sha1;
  const paperChanged = pinKey(seen.paper) !== pinKey(live.paper);
  const fabricChanged = pinKey(seen.fabric) !== pinKey(live.fabric);
  const velocityChanged = pinKey(seen.velocity) !== pinKey(live.velocity);
  const picked = new Set<string>();
  if (force || vanillaChanged) {
    picked.add("vanilla");
  }
  if (live.paper && (force || paperChanged)) {
    picked.add("paper");
  }
  if (live.fabric && (force || fabricChanged || vanillaChanged)) {
    picked.add("fabric");
  }
  if (live.velocity && live.paper && (force || velocityChanged || paperChanged)) {
    picked.add("velocity");
  }
  if (live.velocity && live.fabric && (force || velocityChanged || fabricChanged || vanillaChanged)) {
    picked.add("velocity-fabric");
  }
  return order.filter((target) => picked.has(target));
}

function pinKey(pin: { version: string; build?: number; loader?: string; installer?: string; sha1?: string; sha256?: string } | null): string {
  if (!pin) {
    return "";
  }
  return [pin.version, pin.build ?? "", pin.loader ?? "", pin.installer ?? "", pin.sha1 ?? "", pin.sha256 ?? ""].join("|");
}

async function main(): Promise<void> {
  if (process.argv.includes("--self-test")) {
    selfTest();
    return;
  }
  const seenPath = process.env.MVMCC_SEEN && (await exists(process.env.MVMCC_SEEN))
    ? process.env.MVMCC_SEEN
    : path.join(root, "upstreams.json");
  const seen = JSON.parse(await readFile(seenPath, "utf8")) as UpstreamSet;
  const live = await fetchLive();
  const force = process.env.MVMCC_FORCE === "true";
  const targets = changedTargets(seen, live, force);
  const matrix = {
    checked_at: new Date().toISOString(),
    ran: targets.length > 0,
    reason: targets.length === 0 ? "upstreams unchanged" : `run ${targets.join(", ")}`,
    targets,
    seen_from: seenPath,
    seen,
    live,
  };
  const resultsDir = path.join(root, "results");
  await mkdir(resultsDir, { recursive: true });
  await writeFile(path.join(resultsDir, "matrix.json"), `${JSON.stringify(matrix, null, 2)}\n`);
  await writeFile(path.join(root, "upstreams-live.json"), `${JSON.stringify(live, null, 2)}\n`);
  setOutput("targets", JSON.stringify(targets));
  console.log(`upstreams targets=${targets.join(",") || "(none)"} reason=${matrix.reason}`);
}

async function fetchLive(): Promise<UpstreamSet> {
  const manifest = await getJson("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json");
  const release = String(manifest.latest.release);
  const entry = (manifest.versions as { id: string; url: string }[]).find((item) => item.id === release);
  if (!entry) {
    throw new Error(`version manifest has no ${release}`);
  }
  const version = await getJson(entry.url);
  const server = version.downloads.server as { sha1: string; url: string };
  const vanilla = { version: release, sha1: server.sha1, url: server.url };
  const [paper, fabric, velocity] = await Promise.all([
    fetchPaper(release),
    fetchFabric(release),
    fetchVelocity(),
  ]);
  return { vanilla, paper, fabric, velocity };
}

async function fetchPaper(version: string): Promise<UpstreamSet["paper"]> {
  const response = await fetch(`https://fill.papermc.io/v3/projects/paper/versions/${version}/builds?channel=STABLE`, {
    headers: { "User-Agent": userAgent },
  });
  if (!response.ok) {
    return null;
  }
  const body = (await response.json()) as { id?: number; downloads?: { "server:default"?: { sha256?: string; url?: string } } }[] | { ok?: boolean };
  if (!Array.isArray(body) || body.length === 0) {
    return null;
  }
  const download = body[0].downloads?.["server:default"];
  if (!body[0].id || !download?.sha256 || !download.url) {
    return null;
  }
  return { version, build: body[0].id, sha256: download.sha256, url: download.url };
}

async function fetchFabric(version: string): Promise<UpstreamSet["fabric"]> {
  const loadersResponse = await fetch(`https://meta.fabricmc.net/v2/versions/loader/${version}`);
  if (!loadersResponse.ok) {
    return null;
  }
  const loaders = (await loadersResponse.json()) as { loader: { version: string; stable: boolean } }[];
  const loader = loaders.find((item) => item.loader.stable) ?? loaders[0];
  if (!loader) {
    return null;
  }
  const installers = (await getJson("https://meta.fabricmc.net/v2/versions/installer")) as { version: string; stable: boolean }[];
  const installer = installers.find((item) => item.stable) ?? installers[0];
  if (!installer) {
    return null;
  }
  const url = `https://meta.fabricmc.net/v2/versions/loader/${version}/${loader.loader.version}/${installer.version}/server/jar`;
  const jar = await fetch(url);
  if (!jar.ok) {
    return null;
  }
  const bytes = Buffer.from(await jar.arrayBuffer());
  return {
    version,
    loader: loader.loader.version,
    installer: installer.version,
    sha256: createHash("sha256").update(bytes).digest("hex"),
    url,
  };
}

async function fetchVelocity(): Promise<UpstreamSet["velocity"]> {
  const project = await getJson("https://fill.papermc.io/v3/projects/velocity", true);
  const groups = Object.values(project.versions as Record<string, string[]>);
  const version = groups.flat().find((item) => !item.includes("SNAPSHOT"));
  if (!version) {
    return null;
  }
  const builds = await getJson(`https://fill.papermc.io/v3/projects/velocity/versions/${version}/builds?channel=STABLE`, true);
  if (!Array.isArray(builds) || builds.length === 0) {
    return null;
  }
  const download = builds[0].downloads?.["server:default"];
  if (!builds[0].id || !download?.sha256 || !download.url) {
    return null;
  }
  return { version, build: builds[0].id, sha256: download.sha256, url: download.url };
}

async function getJson(url: string, paper = false): Promise<any> {
  const response = await fetch(url, paper ? { headers: { "User-Agent": userAgent } } : undefined);
  if (!response.ok) {
    throw new Error(`${url} ${response.status}`);
  }
  return response.json();
}

function setOutput(name: string, value: string): void {
  const file = process.env.GITHUB_OUTPUT;
  if (!file) {
    return;
  }
  appendFileSync(file, `${name}=${value}\n`);
}

async function exists(file: string): Promise<boolean> {
  try {
    await readFile(file);
    return true;
  } catch {
    return false;
  }
}

function selfTest(): void {
  const base: UpstreamSet = {
    vanilla: { version: "26.3", sha1: "aaa", url: "http://vanilla" },
    paper: { version: "26.3", build: 272, sha256: "bbb", url: "http://paper" },
    fabric: { version: "26.3", loader: "0.20.1", installer: "1.1.2", sha256: "ccc", url: "http://fabric" },
    velocity: { version: "4.3.1", build: 45, sha256: "ddd", url: "http://velocity" },
  };
  const same = changedTargets(base, structuredClone(base), false);
  const paper = changedTargets(base, { ...base, paper: { ...base.paper!, build: 273 } }, false);
  const velocity = changedTargets(base, { ...base, velocity: { ...base.velocity!, build: 46 } }, false);
  const vanilla = changedTargets(base, { ...base, vanilla: { ...base.vanilla, sha1: "eee" } }, false);
  const missingPaper = changedTargets(base, { ...base, paper: null }, false);
  const forced = changedTargets(base, structuredClone(base), true);
  assert(same.length === 0, `unchanged selected ${same}`);
  assert(paper.join() === "paper,velocity", `paper selected ${paper}`);
  assert(velocity.join() === "velocity,velocity-fabric", `velocity selected ${velocity}`);
  assert(vanilla.join() === "vanilla,fabric,velocity-fabric", `vanilla selected ${vanilla}`);
  assert(missingPaper.length === 0, `missing paper selected ${missingPaper}`);
  assert(forced.join() === order.join(), `force selected ${forced}`);
  console.log("upstreams self-test pass");
}

function assert(ok: boolean, message: string): void {
  if (!ok) {
    throw new Error(message);
  }
}

main().catch((err: unknown) => {
  console.error(err);
  process.exitCode = 1;
});
