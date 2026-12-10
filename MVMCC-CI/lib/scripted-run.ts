// Driving a scripted run alongside RCON: the client's step results, and server commands.
import { readFile } from "node:fs/promises";

import { completeLines } from "./events.ts";
import type { Rcon } from "./rcon.ts";

/** One line of the client's events file. */
export interface Step {
  step: number;
  action: string;
  pass: boolean;
  evidence: { decoded?: string; json?: string; ping?: number } | null;
}

export async function nextStep(eventsPath: string, state: { steps: Step[] }, timeoutMs: number): Promise<void> {
  const index = state.steps.length;
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    const text = await readFile(eventsPath, "utf8").catch(() => "");
    const row = completeLines<Step>(text)
      .find((item) => item.step === index);
    if (row) {
      state.steps.push(row);
      if (!row.pass) {
        throw new Error(`step ${index} ${row.action} failed`);
      }
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error(`timed out waiting for step ${index}`);
}

export async function send(rcon: Rcon, command: string): Promise<{ command: string; reply: string }> {
  return { command, reply: await rcon.command(command) };
}

export async function waitForPlayer(rcon: Rcon, name: string): Promise<string> {
  const started = Date.now();
  let reply = "";
  while (Date.now() - started < 10_000) {
    reply = await rcon.command("list");
    if (reply.includes(name)) {
      return reply;
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error(`player ${name} did not appear in list: ${reply}`);
}
