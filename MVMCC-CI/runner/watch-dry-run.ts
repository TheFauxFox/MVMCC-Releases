import { spawn } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

const child = spawn(process.execPath, ["--experimental-strip-types", "runner/watch.ts"], {
  cwd: root,
  env: { ...process.env, MVMCC_WATCH_SNAPSHOT_PREFIX: "26.4" },
  stdio: "inherit",
});
child.on("exit", (code) => {
  process.exitCode = code ?? 1;
});