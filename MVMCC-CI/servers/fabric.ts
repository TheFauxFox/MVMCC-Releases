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

export const FABRIC_26_4 = {
  version: "26.4",
  protocol: 778,
  loader: "0.20.1",
  installer: "1.1.2",
  sha256: "c77571c34e23b273e7e974826b001ab6452feb9077f5b70db947ded06438e8f0",
  url: "https://meta.fabricmc.net/v2/versions/loader/26.4/0.20.1/1.1.2/server/jar",
};

/** 26.4 unless the command line says `26.3`. */
const FABRIC = process.argv.includes("26.3") ? FABRIC_26_3 : FABRIC_26_4;

export function resolvedFabric() {
  return {
    ...FABRIC,
    version: process.env.MVMCC_FABRIC_VERSION ?? FABRIC.version,
    loader: process.env.MVMCC_FABRIC_LOADER ?? FABRIC.loader,
    installer: process.env.MVMCC_FABRIC_INSTALLER ?? FABRIC.installer,
    sha256: process.env.MVMCC_FABRIC_SHA256 ?? FABRIC.sha256,
    url: process.env.MVMCC_FABRIC_URL ?? FABRIC.url,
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
