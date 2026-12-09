import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";

export const VELOCITY_4_3_1 = {
  version: "4.3.1",
  build: 45,
  sha256: "0844bcabdcdb4f5b875906fd4c3365bc1bb76918e42bc595ed88ad195258dd75",
  url: "https://fill-data.papermc.io/v1/objects/0844bcabdcdb4f5b875906fd4c3365bc1bb76918e42bc595ed88ad195258dd75/velocity-4.3.1-45.jar",
};

/** The first Velocity with 26.4 (and its new login encryption); a snapshot of 4.3.2. */
export const VELOCITY_4_3_2_SNAPSHOT = {
  version: "4.3.2-SNAPSHOT",
  build: 56,
  sha256: "b0f6f8cc2e626da9a9064a88f6d1057cc541b2deb3816775e8520f100baa1111",
  url: "https://fill-data.papermc.io/v1/objects/b0f6f8cc2e626da9a9064a88f6d1057cc541b2deb3816775e8520f100baa1111/velocity-4.3.2-SNAPSHOT-56.jar",
};

/** 26.4 unless the command line says `26.3`. */
const VELOCITY = process.argv.includes("26.3") ? VELOCITY_4_3_1 : VELOCITY_4_3_2_SNAPSHOT;

const userAgent = "mvmcc-ci/0.1 (https://github.com/mvmcc)";

export function resolvedVelocity() {
  return {
    ...VELOCITY,
    version: process.env.MVMCC_VELOCITY_VERSION ?? VELOCITY.version,
    build: Number(process.env.MVMCC_VELOCITY_BUILD ?? VELOCITY.build),
    sha256: process.env.MVMCC_VELOCITY_SHA256 ?? VELOCITY.sha256,
    url: process.env.MVMCC_VELOCITY_URL ?? VELOCITY.url,
  };
}

export async function ensureVelocityJar(cacheDir: string): Promise<string> {
  const pinned = resolvedVelocity();
  await mkdir(cacheDir, { recursive: true });
  const jar = path.join(cacheDir, `velocity-${pinned.version}-${pinned.build}.jar`);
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
    throw new Error(`velocity jar download ${response.status}`);
  }
  const bytes = Buffer.from(await response.arrayBuffer());
  const digest = sha256(bytes);
  if (digest !== pinned.sha256) {
    throw new Error(`velocity jar sha256 ${digest}, expected ${pinned.sha256}`);
  }
  await writeFile(jar, bytes);
  return jar;
}

function sha256(bytes: Buffer): string {
  return createHash("sha256").update(bytes).digest("hex");
}
