// Writes Core's protocol data for 1.21 to 26.2: `datagen.ts` for each pinned release,
// then every release name that speaks that protocol.
import { execFileSync } from "node:child_process";
import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { MODERN } from "../servers/modern-versions.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");

for (const version of MODERN) {
  const env = {
    ...process.env,
    MVMCC_VANILLA_VERSION: version.version,
    MVMCC_VANILLA_SHA1: version.sha1,
    MVMCC_VANILLA_URL: version.url,
  };
  const datagen = path.join(root, "runner", "datagen.ts");
  execFileSync(process.execPath, ["--experimental-strip-types", datagen, "--no-languages"], { env, stdio: "inherit" });
}
const indexPath = path.join(core, "protocol-data", "index.json");
const index = JSON.parse(await readFile(indexPath, "utf8"));
for (const version of MODERN) {
  const entry = index.protocols.find((row: { protocol: number }) => row.protocol === version.protocol);
  if (!entry) throw new Error(`datagen wrote no protocol ${version.protocol} for ${version.version}`);
  entry.versions = version.releases;
}
index.protocols.sort((a: { protocol: number }, b: { protocol: number }) => a.protocol - b.protocol);
await writeFile(indexPath, `${JSON.stringify(index, null, 2)}\n`);
