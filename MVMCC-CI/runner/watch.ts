import { appendFileSync } from "node:fs";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
const floor = "26.3";
const coreRepo = process.env.MVMCC_CORE_REPO ?? "TheFauxFox/MVMCC-Core";
const userAgent = "mvmcc-ci/0.1 (https://github.com/mvmcc)";

interface ManifestVersion {
  id: string;
  type: string;
  url: string;
}

export function compareVersions(left: string, right: string): number {
  const a = parts(left);
  const b = parts(right);
  if (!a || !b) {
    return left < right ? -1 : left > right ? 1 : 0;
  }
  const count = Math.max(a.length, b.length);
  for (let i = 0; i < count; i += 1) {
    const diff = (a[i] ?? 0) - (b[i] ?? 0);
    if (diff !== 0) {
      return diff;
    }
  }
  return 0;
}

/** Oldest release at or above 26.3 that is not already in protocol-data. Snapshots and 1.x are ignored. */
export function selectRelease(versions: ManifestVersion[], known: string[]): ManifestVersion | null {
  const have = new Set(known);
  const eligible = versions.filter((item) => item.type === "release" && compareVersions(item.id, floor) >= 0 && !have.has(item.id));
  eligible.sort((a, b) => compareVersions(a.id, b.id));
  return eligible[0] ?? null;
}

/** Latest snapshot for a major.minor prefix (dry-run pipeline). Release ids win when present. */
export function selectSnapshot(versions: ManifestVersion[], prefix: string, known: string[]): ManifestVersion | null {
  const have = new Set(known);
  const snap = versions
    .filter((item) => item.type === "snapshot" && item.id.startsWith(`${prefix}-`) && !have.has(item.id))
    .sort((a, b) => compareVersions(a.id, b.id));
  return snap[snap.length - 1] ?? null;
}

function parts(id: string): number[] | null {
  if (!/^\d+(?:\.\d+)*$/.test(id)) {
    return null;
  }
  return id.split(".").map((piece) => Number(piece));
}

async function main(): Promise<void> {
  if (process.argv.includes("--self-test")) {
    selfTest();
    return;
  }
  const index = JSON.parse(await readFile(path.join(core, "protocol-data", "index.json"), "utf8")) as {
    protocols: { versions: string[] }[];
  };
  const known = index.protocols.flatMap((entry) => entry.versions);
  const manifest = (await getJson("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json")) as {
    versions: ManifestVersion[];
  };
  const dryPrefix = process.env.MVMCC_WATCH_SNAPSHOT_PREFIX?.trim() ?? "";
  const picked = dryPrefix
    ? selectSnapshot(manifest.versions, dryPrefix, known) ?? selectRelease(manifest.versions, known)
    : selectRelease(manifest.versions, known);
  const pending = picked && (await branchExists(`protocol-data/${picked.id}`)) ? null : picked;
  const detail = pending ? await releaseDetail(pending) : null;
  const resultsDir = path.join(root, "results");
  await mkdir(resultsDir, { recursive: true });
  await writeFile(
    path.join(resultsDir, "watch.json"),
    `${JSON.stringify({ checked_at: new Date().toISOString(), floor, dry_snapshot_prefix: dryPrefix || null, known, selected: detail }, null, 2)}\n`,
  );
  setOutput("version", detail?.version ?? "");
  setOutput("sha1", detail?.sha1 ?? "");
  setOutput("url", detail?.url ?? "");
  setOutput("java", detail ? String(detail.java) : "");
  console.log(detail ? `watch version=${detail.version} protocol-data pull request needed` : "watch version=(none)");
}

async function releaseDetail(item: ManifestVersion): Promise<{ version: string; sha1: string; url: string; java: number }> {
  const body = (await getJson(item.url)) as {
    downloads: { server: { sha1: string; url: string } };
    javaVersion: { majorVersion: number };
  };
  return {
    version: item.id,
    sha1: body.downloads.server.sha1,
    url: body.downloads.server.url,
    java: body.javaVersion.majorVersion,
  };
}

async function branchExists(branch: string): Promise<boolean> {
  const token = process.env.SUBMODULES_TOKEN ?? process.env.GH_TOKEN ?? "";
  const response = await fetch(`https://api.github.com/repos/${coreRepo}/git/ref/heads/${branch}`, {
    headers: {
      Accept: "application/vnd.github+json",
      "User-Agent": userAgent,
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
  });
  if (response.status === 404) {
    return false;
  }
  if (!response.ok) {
    throw new Error(`branch check ${response.status} for ${branch}`);
  }
  return true;
}

async function getJson(url: string): Promise<unknown> {
  const response = await fetch(url, { headers: { "User-Agent": userAgent } });
  if (!response.ok) {
    throw new Error(`${url} returned ${response.status}`);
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

function selfTest(): void {
  const versions: ManifestVersion[] = [
    { id: "26.5", type: "release", url: "https://example/26.5" },
    { id: "26.4-pre1", type: "snapshot", url: "https://example/pre" },
    { id: "26.4", type: "release", url: "https://example/26.4" },
    { id: "26.3", type: "release", url: "https://example/26.3" },
    { id: "26.2", type: "release", url: "https://example/26.2" },
    { id: "1.21.11", type: "release", url: "https://example/1.21" },
    { id: "26.10", type: "release", url: "https://example/26.10" },
  ];
  const known = ["26.3"];
  const next = selectRelease(versions, known);
  assert(next?.id === "26.4", `expected 26.4, got ${next?.id}`);
  assert(selectRelease(versions, ["26.3", "26.4"])?.id === "26.5", "26.5 should follow 26.4");
  assert(selectRelease(versions, ["26.3", "26.4", "26.5"])?.id === "26.10", "26.10 is newer than 26.5");
  assert(selectRelease(versions, ["26.3", "26.4", "26.5", "26.10"]) === null, "known releases should not be selected");
  assert(compareVersions("26.10", "26.3") > 0, "26.10 sorts after 26.3");
  assert(compareVersions("26.3", "26.3") === 0, "26.3 compares equal");
  assert(compareVersions("1.21.11", "26.3") < 0, "1.21.11 is below the floor");
  assert(selectSnapshot(versions, "26.4", known)?.id === "26.4-pre1", "26.4-pre1 is latest 26.4 snapshot");
  console.log("watch self-test pass");
}

function assert(ok: boolean, message: string): void {
  if (!ok) {
    throw new Error(message);
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  main().catch((err: unknown) => {
    console.error(err);
    process.exitCode = 1;
  });
}
