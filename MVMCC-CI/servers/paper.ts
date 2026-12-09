import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { access, copyFile, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";

export const PAPER_26_3 = {
  version: "26.3",
  protocol: 777,
  build: 272,
  sha256: "39b0e9c5ff7aaf095ae2e55f514036fb3e9ecacc9b980f6aff0fe858702d2d04",
  url: "https://fill-data.papermc.io/v1/objects/39b0e9c5ff7aaf095ae2e55f514036fb3e9ecacc9b980f6aff0fe858702d2d04/paper-26.3-272.jar",
};

/** Paper 26.4 has only alpha builds so far; this is the newest. */
export const PAPER_26_4 = {
  version: "26.4",
  protocol: 778,
  build: 57,
  sha256: "c0d451648949686d131a322799ff9a96e291973b77c67d4c5cc804a147d97eb1",
  url: "https://fill-data.papermc.io/v1/objects/c0d451648949686d131a322799ff9a96e291973b77c67d4c5cc804a147d97eb1/paper-26.4-57.jar",
};

/** 26.4 unless the command line says `26.3`, as for the vanilla runners. */
const PAPER = process.argv.includes("26.3") ? PAPER_26_3 : PAPER_26_4;

/** The last Paper for protocol 47 (1.8 to 1.8.9 clients join it). */
export const PAPER_1_8_8 = {
  version: "1.8.8",
  protocol: 47,
  build: 445,
  sha256: "7ff6d2cec671ef0d95b3723b5c92890118fb882d73b7f8fa0a2cd31d97c55f86",
  url: "https://fill-data.papermc.io/v1/objects/7ff6d2cec671ef0d95b3723b5c92890118fb882d73b7f8fa0a2cd31d97c55f86/paper-1.8.8-445.jar",
};

const userAgent = "mvmcc-ci/0.1 (https://github.com/mvmcc)";

export function resolvedPaper() {
  return {
    ...PAPER,
    version: process.env.MVMCC_PAPER_VERSION ?? PAPER.version,
    build: Number(process.env.MVMCC_PAPER_BUILD ?? PAPER.build),
    sha256: process.env.MVMCC_PAPER_SHA256 ?? PAPER.sha256,
    url: process.env.MVMCC_PAPER_URL ?? PAPER.url,
  };
}

export async function ensurePaperJar(cacheDir: string, pinned = resolvedPaper()): Promise<string> {
  await mkdir(cacheDir, { recursive: true });
  const jar = path.join(cacheDir, `paper-${pinned.version}-${pinned.build}.jar`);
  try {
    const existing = await readFile(jar);
    if (sha256(existing) === pinned.sha256) {
      return jar;
    }
  } catch {
    // download below
  }
  const response = await fetch(pinned.url, { headers: { "User-Agent": userAgent } });
  if (!response.ok) {
    throw new Error(`paper jar download ${response.status}`);
  }
  const bytes = Buffer.from(await response.arrayBuffer());
  const digest = sha256(bytes);
  if (digest !== pinned.sha256) {
    throw new Error(`paper jar sha256 ${digest}, expected ${pinned.sha256}`);
  }
  await writeFile(jar, bytes);
  return jar;
}

function sha256(bytes: Buffer): string {
  return createHash("sha256").update(bytes).digest("hex");
}

/**
 * Paper 1.8.8 ships as a patcher that fetches Mojang's jar and patches it on first run.
 * Do that once and keep the result, so test servers don't each download it again.
 */
export async function ensurePaperPatched(cacheDir: string): Promise<string> {
  const out = path.join(cacheDir, `paper-${PAPER_1_8_8.version}-${PAPER_1_8_8.build}-patched.jar`);
  try {
    await access(out);
    return out;
  } catch {
    // patch below
  }
  const patcher = path.resolve(await ensurePaperJar(cacheDir, PAPER_1_8_8));
  const dir = path.join(cacheDir, "paper-patch");
  await mkdir(dir, { recursive: true });
  // Without an accepted EULA the server stops right after patching.
  await new Promise<void>((resolve, reject) => {
    const child = spawn("java", ["-jar", patcher, "nogui"], { cwd: dir, stdio: "ignore", timeout: 120_000 });
    child.once("error", reject);
    child.once("exit", () => resolve());
  });
  await copyFile(path.join(dir, "cache", `patched_${PAPER_1_8_8.version}.jar`), out);
  await rm(dir, { recursive: true, force: true });
  return out;
}
