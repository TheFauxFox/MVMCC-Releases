import { readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import type { UpstreamSet } from "./upstreams.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const files: Record<string, string> = {
  vanilla: "./vanilla.ts",
  paper: "./paper.ts",
  fabric: "./fabric.ts",
  velocity: "./velocity.ts",
  "velocity-fabric": "./velocity-fabric.ts",
};

async function main(): Promise<void> {
  const target = process.argv[2];
  const file = files[target];
  if (!file) {
    throw new Error(`unknown nightly target ${target}`);
  }
  const live = JSON.parse(await readFile(path.join(root, "upstreams-live.json"), "utf8")) as UpstreamSet;
  process.env.MVMCC_VANILLA_VERSION = live.vanilla.version;
  process.env.MVMCC_VANILLA_SHA1 = live.vanilla.sha1;
  process.env.MVMCC_VANILLA_URL = live.vanilla.url;
  if (live.paper) {
    process.env.MVMCC_PAPER_VERSION = live.paper.version;
    process.env.MVMCC_PAPER_BUILD = String(live.paper.build);
    process.env.MVMCC_PAPER_SHA256 = live.paper.sha256;
    process.env.MVMCC_PAPER_URL = live.paper.url;
  }
  if (live.fabric) {
    process.env.MVMCC_FABRIC_VERSION = live.fabric.version;
    process.env.MVMCC_FABRIC_LOADER = live.fabric.loader;
    process.env.MVMCC_FABRIC_INSTALLER = live.fabric.installer;
    process.env.MVMCC_FABRIC_SHA256 = live.fabric.sha256;
    process.env.MVMCC_FABRIC_URL = live.fabric.url;
  }
  if (live.velocity) {
    process.env.MVMCC_VELOCITY_VERSION = live.velocity.version;
    process.env.MVMCC_VELOCITY_BUILD = String(live.velocity.build);
    process.env.MVMCC_VELOCITY_SHA256 = live.velocity.sha256;
    process.env.MVMCC_VELOCITY_URL = live.velocity.url;
  }
  await import(file);
}

main().catch((err: unknown) => {
  console.error(err);
  process.exitCode = 1;
});
