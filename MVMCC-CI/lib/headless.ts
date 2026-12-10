// Building and waiting for the headless client.
import { spawn, type ChildProcess } from "node:child_process";
import path from "node:path";

import { CORE } from "../servers/vanilla.ts";

export const HEADLESS = path.join(
  CORE,
  "target",
  process.platform === "win32" ? "debug/mvmcc-headless.exe" : "debug/mvmcc-headless",
);

export function buildHeadless(): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn("cargo", ["build", "-p", "mvmcc-headless", "--manifest-path", path.join(CORE, "Cargo.toml")], {
      stdio: "inherit",
    });
    child.once("error", reject);
    child.once("exit", (code) => {
      if (code === 0) {
        resolve();
        return;
      }
      reject(new Error(`cargo build exited ${code}`));
    });
  });
}

export function exitCode(child: ChildProcess): Promise<number> {
  return new Promise((resolve, reject) => {
    if (child.exitCode !== null) {
      resolve(child.exitCode);
      return;
    }
    child.once("error", reject);
    child.once("exit", (code) => resolve(code ?? 1));
  });
}

export function waitExit(child: ChildProcess, timeoutMs: number): Promise<void> {
  return new Promise((resolve) => {
    if (child.exitCode !== null) {
      resolve();
      return;
    }
    const timer = setTimeout(() => resolve(), timeoutMs);
    child.once("exit", () => {
      clearTimeout(timer);
      resolve();
    });
  });
}
