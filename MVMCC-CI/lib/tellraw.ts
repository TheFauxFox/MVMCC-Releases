/**
 * `/tellraw` stress test: a real server sends awkward components, and the spans Core
 * decodes must be exactly these. The expectations follow vanilla's rules.
 */
import { spawn } from "node:child_process";
import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { isDeepStrictEqual } from "node:util";

import { completeLines } from "./events.ts";
import type { Rcon } from "./rcon.ts";

const name = "Mvmcc";
const uuid = "a521fdba-1d6c-3812-b364-41fd7df928ca";

interface Span {
  text: string;
  color?: string;
  bold?: boolean;
  italic?: boolean;
  underlined?: boolean;
  strikethrough?: boolean;
  hover?: Span[];
  click?: Record<string, string>;
}

interface Case {
  label: string;
  /** The component: an object (sent as JSON), or SNBT when the number types matter. */
  send: unknown;
  expect: Span[];
}

const GRAY = "#aaaaaa";
const colors: [string, string][] = [
  ["black", "#000000"], ["dark_blue", "#0000aa"], ["dark_green", "#00aa00"], ["dark_aqua", "#00aaaa"],
  ["dark_red", "#aa0000"], ["dark_purple", "#aa00aa"], ["gold", "#ffaa00"], ["gray", GRAY],
  ["dark_gray", "#555555"], ["blue", "#5555ff"], ["green", "#55ff55"], ["aqua", "#55ffff"],
  ["red", "#ff5555"], ["light_purple", "#ff55ff"], ["yellow", "#ffff55"], ["white", "#ffffff"],
];

const entityTooltip = (title: string, type: string, id: string): Span[] => [
  { text: title },
  { text: `\nType: ${type}\n${id}`, color: GRAY },
];

const clicked = (text: string, action: string, value: string): Span => ({ text, click: { [action]: value } });

const cases: Case[] = [
  {
    label: "styles and inheritance",
    send: {
      text: "a", color: "gold", bold: true,
      extra: [
        { text: "b", italic: true },
        { text: "c", bold: false, color: "#123456", underlined: true, strikethrough: true },
        "d",
      ],
    },
    expect: [
      { text: "a", color: "#ffaa00", bold: true },
      { text: "b", color: "#ffaa00", bold: true, italic: true },
      { text: "c", color: "#123456", underlined: true, strikethrough: true },
      { text: "d", color: "#ffaa00", bold: true },
    ],
  },
  {
    label: "every named colour",
    send: { text: "", extra: colors.map(([color]) => ({ text: color, color })) },
    expect: colors.map(([text, color]) => ({ text, color })),
  },
  {
    label: "deep nesting",
    send: {
      text: "1", color: "red",
      extra: [
        { text: "2", italic: true, extra: [{ text: "3", color: "blue", extra: [{ text: "4", italic: false, extra: [{ text: "5" }] }] }] },
        { text: "6" },
      ],
    },
    expect: [
      { text: "1", color: "#ff5555" },
      { text: "2", color: "#ff5555", italic: true },
      { text: "3", color: "#5555ff", italic: true },
      { text: "45", color: "#5555ff" },
      { text: "6", color: "#ff5555" },
    ],
  },
  {
    label: "click events",
    send: {
      text: "",
      extra: [
        { text: "run", click_event: { action: "run_command", command: "/list" } },
        { text: "suggest", click_event: { action: "suggest_command", command: "/msg x " } },
        { text: "copy", click_event: { action: "copy_to_clipboard", value: "copied" } },
        { text: "url", click_event: { action: "open_url", url: "https://example.com/a?b=1" } },
      ],
    },
    expect: [
      clicked("run", "run_command", "/list"),
      clicked("suggest", "suggest_command", "/msg x "),
      clicked("copy", "copy_to_clipboard", "copied"),
      clicked("url", "open_url", "https://example.com/a?b=1"),
    ],
  },
  {
    label: "hover text, inherited by children",
    send: {
      text: "p",
      hover_event: { action: "show_text", value: { text: "tip", color: "aqua", extra: ["!"] } },
      extra: ["q", { text: "r", color: "red" }],
    },
    expect: [
      { text: "pq", hover: [{ text: "tip!", color: "#55ffff" }] },
      { text: "r", color: "#ff5555", hover: [{ text: "tip!", color: "#55ffff" }] },
    ],
  },
  {
    label: "hover item",
    send: { text: "i", hover_event: { action: "show_item", id: "minecraft:diamond_sword", count: 3 } },
    expect: [{ text: "i", hover: [{ text: "Diamond Sword x3" }] }],
  },
  {
    label: "hover entity",
    send: { text: "e", hover_event: { action: "show_entity", id: "minecraft:pig", uuid: "00000000-0000-0000-0000-000000000007", name: "Bob" } },
    expect: [{ text: "e", hover: entityTooltip("Bob", "Pig", "00000000-0000-0000-0000-000000000007") }],
  },
  {
    label: "translation with a styled argument",
    send: { translate: "multiplayer.player.joined", color: "yellow", with: [{ text: "Zed", color: "green" }] },
    expect: [
      { text: "Zed", color: "#55ff55" },
      { text: " joined the game", color: "#ffff55" },
    ],
  },
  {
    label: "positional arguments in a fallback",
    send: { translate: "mvmcc.missing", fallback: "%2$s then %1$s %%", with: ["a", "b"] },
    expect: [{ text: "b then a %" }],
  },
  { label: "unknown key", send: { translate: "mvmcc.nothing" }, expect: [{ text: "mvmcc.nothing" }] },
  {
    label: "number arguments",
    send: `{translate:"mvmcc.n",fallback:"%s|%s|%s|%s|%s",with:[42,2.5d,100000000.0d,-7L,0.5f]}`,
    expect: [{ text: "42|2.5|1.0E8|-7|0.5" }],
  },
  {
    label: "translations inside a translation",
    send: { translate: "chat.type.text", with: [{ translate: "entity.minecraft.pig", color: "light_purple" }, { translate: "item.minecraft.diamond", bold: true }] },
    expect: [
      { text: "<" },
      { text: "Pig", color: "#ff55ff" },
      { text: "> " },
      { text: "Diamond", bold: true },
    ],
  },
  {
    label: "legacy section codes",
    send: { text: "§cr§lb§rp", color: "green" },
    expect: [
      { text: "r", color: "#ff5555" },
      { text: "b", color: "#ff5555", bold: true },
      { text: "p", color: "#55ff55" },
    ],
  },
  { label: "unicode", send: { text: "玩家 é 🗡️" }, expect: [{ text: "玩家 é 🗡️" }] },
  {
    label: "selector",
    send: { selector: "@s" },
    expect: [{ text: name, click: { suggest_command: `/tell ${name} ` }, hover: entityTooltip(name, "Player", uuid) }],
  },
  { label: "score", send: { score: { name, objective: "mvmcc" } }, expect: [{ text: "7" }] },
  {
    // The server pretty-prints the value itself.
    label: "storage value",
    send: { nbt: "v", storage: "mvmcc:ci" },
    expect: [{ text: '"' }, { text: "stored", color: "#55ff55" }, { text: '"' }],
  },
  // We have no key bindings, so a keybind shows the action's name.
  { label: "keybind", send: { text: "press ", extra: [{ keybind: "key.jump" }] }, expect: [{ text: "press Jump" }] },
  // Sprites can't be drawn, so they read as vanilla's own fallback text.
  {
    label: "sprites",
    send: { text: "", extra: [{ sprite: "item/diamond" }, { atlas: "minecraft:gui", sprite: "icon/x" }] },
    expect: [{ text: "[item/diamond][icon/x@gui]" }],
  },
  { label: "player head", send: { text: "", extra: [{ player: { name: "Steve" } }] }, expect: [{ text: "[Steve head]" }] },
  { label: "object with its own fallback", send: { sprite: "item/diamond", fallback: "gem" }, expect: [{ text: "gem" }] },
];

export interface TellrawResult {
  pass: boolean;
  error: string | null;
  cases: number;
  failed: { label: string; reply: string; expected: Span[]; got: unknown }[];
}

/** Joins the running server and sends every case through RCON. */
export async function runTellraw(rcon: Rcon, work: string, port: number, headlessBin: string): Promise<TellrawResult> {
  const scenarioPath = path.join(work, "tellraw.json");
  const eventsPath = path.join(work, "tellraw.jsonl");
  const steps = [
    { expect: "status", equals: "play", timeout_ms: 20_000 },
    { expect: "chat", contains: "tellraw ready", timeout_ms: 20_000 },
    ...cases.map(() => ({ expect: "chat", spans: true, timeout_ms: 5_000 })),
  ];
  await writeFile(scenarioPath, JSON.stringify({ server: `127.0.0.1:${port}`, name, steps }, null, 2));
  await writeFile(eventsPath, "");
  const client = spawn(headlessBin, ["conformance", scenarioPath, "--events", eventsPath], {
    stdio: "ignore",
    timeout: 180_000,
  });
  const result: TellrawResult = { pass: false, error: null, cases: cases.length, failed: [] };
  type Row = { step: number; pass: boolean; evidence: { spans?: unknown } | null };
  const row = async (index: number): Promise<Row> => {
    for (const started = Date.now(); Date.now() - started < 30_000; ) {
      const found = completeLines<Row>(await readFile(eventsPath, "utf8")).find((item) => item.step === index);
      if (found) return found;
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    throw new Error(`no tellraw step ${index}`);
  };
  try {
    await row(0);
    await rcon.command("scoreboard objectives add mvmcc dummy");
    await rcon.command(`scoreboard players set ${name} mvmcc 7`);
    await rcon.command('data modify storage mvmcc:ci v set value "stored"');
    await rcon.command(`tellraw ${name} "tellraw ready"`);
    await row(1);
    for (const [i, item] of cases.entries()) {
      const component = typeof item.send === "string" ? item.send : JSON.stringify(item.send);
      // `@s` in a selector must mean the player, not the console.
      const reply = await rcon.command(`execute as ${name} run tellraw @s ${component}`);
      const got = await row(i + 2);
      if (!got.pass) {
        // Nothing arrived: the later steps never run.
        result.failed.push({ label: item.label, reply, expected: item.expect, got: null });
        break;
      }
      if (!isDeepStrictEqual(got.evidence?.spans, item.expect)) {
        result.failed.push({ label: item.label, reply, expected: item.expect, got: got.evidence?.spans });
      }
    }
    result.pass = result.failed.length === 0;
  } catch (err) {
    result.error = err instanceof Error ? err.message : String(err);
  } finally {
    client.kill();
  }
  return result;
}
