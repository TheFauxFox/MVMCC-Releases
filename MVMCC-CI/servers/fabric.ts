import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";

export const FABRIC_26_3 = {
  version: "26.3",
  protocol: 777,
  loader: "0.20.1",
  installer: "1.1.2",
  sha256: "70446947655b4f8f286aba896aa4c19a255e8ca8a730636ef2a6017ae4415d95",
  url: "https://meta.fabricmc.net/v2/versions/loader/26.3/0.20.1/1.1.2/server/jar",
};

export function resolvedFabric() {
  return {
    ...FABRIC_26_3,
    version: process.env.MVMCC_FABRIC_VERSION ?? FABRIC_26_3.version,
    loader: process.env.MVMCC_FABRIC_LOADER ?? FABRIC_26_3.loader,
    installer: process.env.MVMCC_FABRIC_INSTALLER ?? FABRIC_26_3.installer,
    sha256: process.env.MVMCC_FABRIC_SHA256 ?? FABRIC_26_3.sha256,
    url: process.env.MVMCC_FABRIC_URL ?? FABRIC_26_3.url,
  };
}

export async function ensureFabricJar(cacheDir: string): Promise<string> {
  const pinned = resolvedFabric();
  await mkdir(cacheDir, { recursive: true });
  const jar = path.join(cacheDir, `fabric-server-mc.${pinned.version}-loader.${pinned.loader}-launcher.${pinned.installer}.jar`);
  try {
    const existing = await readFile(jar);
    if (sha256(existing) === pinned.sha256) {
      return jar;
    }
  } catch {
    // download below
  }
  const response = await fetch(pinned.url);
  if (!response.ok) {
    throw new Error(`fabric jar download ${response.status}`);
  }
  const bytes = Buffer.from(await response.arrayBuffer());
  const digest = sha256(bytes);
  if (digest !== pinned.sha256) {
    throw new Error(`fabric jar sha256 ${digest}, expected ${pinned.sha256}`);
  }
  await writeFile(jar, bytes);
  return jar;
}

function sha256(bytes: Buffer): string {
  return createHash("sha256").update(bytes).digest("hex");
}
