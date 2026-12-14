// Writes Core's protocol data for 1.9 to 1.20.6, so that no packet id is typed
// by hand: ids from PrismarineJS/minecraft-data, English from each version's server jar.
// `MVMCC_CORE` says which Core to write into.
import { execFile } from "node:child_process";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

import { FAMILY, type LegacyVersion } from "../servers/legacy-versions.ts";
import { TABLED } from "../servers/modern-versions.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
const cache = path.join(root, ".cache");
const run = promisify(execFile);

/** minecraft-data's packet name to the name the protocol crate uses. */
const NAMES = {
  login: {
    clientbound: { disconnect: "login_disconnect", encryption_begin: "hello", success: "login_finished", compress: "login_compression" },
    serverbound: { login_start: "hello", encryption_begin: "key" },
  },
  play: {
    clientbound: {
      keep_alive: "keep_alive",
      login: "login",
      chat: "chat",
      kick_disconnect: "disconnect",
      player_info: "player_info",
      position: "player_position",
      map_chunk: "level_chunk",
      abilities: "player_abilities",
      game_state_change: "game_event",
      held_item_slot: "set_held_slot",
      update_health: "set_health",
      respawn: "respawn",
      resource_pack_send: "resource_pack_push",
      tab_complete: "command_suggestions",
      custom_payload: "custom_payload",
    },
    serverbound: {
      teleport_confirm: "accept_teleportation",
      tab_complete: "command_suggestion",
      chat: "chat",
      client_command: "client_command",
      settings: "client_information",
      custom_payload: "custom_payload",
      keep_alive: "keep_alive",
      position: "move_player_pos",
      position_look: "move_player_pos_rot",
      flying: "move_player_status_only",
      held_item_slot: "set_carried_item",
      resource_pack_receive: "resource_pack",
    },
  },
} as const;

/** Packets only some of the versions have: from 1.13, and the ones 1.17 split apart. */
const OPTIONAL: Record<string, Record<string, Record<string, string>>> = {
  login: {
    clientbound: { login_plugin_request: "custom_query" },
    serverbound: { login_plugin_response: "custom_query_answer" },
  },
  play: {
    clientbound: {
      combat_event: "player_combat",
      title: "set_title",
      death_combat_event: "player_combat_kill",
      set_title_text: "set_title_text",
      set_title_subtitle: "set_subtitle_text",
      ping: "ping",
      boss_bar: "boss_event",
      scoreboard_objective: "set_objective",
      scoreboard_score: "set_score",
      scoreboard_display_objective: "set_display_objective",
      teams: "set_player_team",
    },
    serverbound: { pong: "pong" },
  },
};

/** From 1.19, signed chat: these replace the single `chat` packet. */
const SIGNED = 759;
const SIGNED_759_NAMES = {
  clientbound: {
    system_chat: "system_chat",
    player_chat: "player_chat",
    declare_commands: "commands",
    entity_status: "entity_event",
  },
  serverbound: { chat_message: "chat", chat_command: "chat_command" },
};
/** From 1.19.1, received messages are acknowledged. */
const ACKNOWLEDGED = 760;
const ACKNOWLEDGED_NAMES = { clientbound: {}, serverbound: { message_acknowledgement: "chat_ack" } };
/** From 1.19.3, a chat session, and `player_info` in two packets. */
const SESSIONS = 761;
const SIGNED_NAMES = {
  clientbound: {
    system_chat: "system_chat",
    player_chat: "player_chat",
    profileless_chat: "disguised_chat",
    player_info: "player_info_update",
    player_remove: "player_info_remove",
    declare_commands: "commands",
    entity_status: "entity_event",
  },
  serverbound: {
    chat_message: "chat",
    chat_command: "chat_command",
    chat_session_update: "chat_session_update",
    message_acknowledgement: "chat_ack",
  },
};

/**
 * From 1.20.2 there is a configuration state, and the crate uses Mojang's names as
 * the 1.21 data generator gives them. Ours first, then what the table may call it. A
 * packet that only some of these versions have is simply left out of the others.
 */
const CONFIGURED = 764;
const CONFIGURED_NAMES: Record<string, Record<string, Record<string, string[]>>> = {
  login: {
    clientbound: {
      login_disconnect: ["disconnect"],
      hello: ["encryption_begin"],
      game_profile: ["success"],
      login_compression: ["compress"],
      custom_query: ["login_plugin_request"],
      cookie_request: ["cookie_request"],
    },
    serverbound: {
      hello: ["login_start"],
      key: ["encryption_begin"],
      custom_query_answer: ["login_plugin_response"],
      login_acknowledged: ["login_acknowledged"],
      cookie_response: ["cookie_response"],
    },
  },
  configuration: {
    clientbound: {
      custom_payload: ["custom_payload"],
      disconnect: ["disconnect"],
      finish_configuration: ["finish_configuration"],
      keep_alive: ["keep_alive"],
      ping: ["ping"],
      registry_data: ["registry_data"],
      resource_pack_push: ["add_resource_pack", "resource_pack_send"],
      cookie_request: ["cookie_request"],
      store_cookie: ["store_cookie"],
      transfer: ["transfer"],
      select_known_packs: ["select_known_packs"],
    },
    serverbound: {
      client_information: ["settings"],
      custom_payload: ["custom_payload"],
      finish_configuration: ["finish_configuration"],
      keep_alive: ["keep_alive"],
      pong: ["pong"],
      resource_pack: ["resource_pack_receive"],
      cookie_response: ["cookie_response"],
      select_known_packs: ["select_known_packs"],
    },
  },
  play: {
    clientbound: {
      chunk_batch_finished: ["chunk_batch_finished"],
      command_suggestions: ["tab_complete"],
      commands: ["declare_commands"],
      cookie_request: ["cookie_request"],
      custom_payload: ["custom_payload"],
      disconnect: ["kick_disconnect"],
      disguised_chat: ["profileless_chat"],
      entity_event: ["entity_status"],
      game_event: ["game_state_change"],
      keep_alive: ["keep_alive"],
      login: ["login"],
      ping: ["ping"],
      player_abilities: ["abilities"],
      player_chat: ["player_chat"],
      player_combat_kill: ["death_combat_event"],
      player_info_remove: ["player_remove"],
      player_info_update: ["player_info"],
      player_position: ["position"],
      resource_pack_push: ["add_resource_pack", "resource_pack_send"],
      respawn: ["respawn"],
      set_action_bar_text: ["action_bar"],
      boss_event: ["boss_bar"],
      set_objective: ["scoreboard_objective"],
      set_score: ["scoreboard_score"],
      set_display_objective: ["scoreboard_display_objective"],
      set_player_team: ["teams"],
      reset_score: ["reset_score"],
      set_carried_item: ["held_item_slot"],
      set_health: ["update_health"],
      set_subtitle_text: ["set_title_subtitle"],
      set_title_text: ["set_title_text"],
      start_configuration: ["start_configuration"],
      store_cookie: ["store_cookie"],
      system_chat: ["system_chat"],
      transfer: ["transfer"],
    },
    serverbound: {
      accept_teleportation: ["teleport_confirm"],
      chat: ["chat_message"],
      chat_ack: ["message_acknowledgement"],
      chat_command: ["chat_command"],
      chat_command_signed: ["chat_command_signed"],
      chat_session_update: ["chat_session_update"],
      chunk_batch_received: ["chunk_batch_received"],
      client_command: ["client_command"],
      client_information: ["settings"],
      command_suggestion: ["tab_complete"],
      configuration_acknowledged: ["configuration_acknowledged"],
      cookie_response: ["cookie_response"],
      custom_payload: ["custom_payload"],
      keep_alive: ["keep_alive"],
      move_player_pos: ["position"],
      move_player_pos_rot: ["position_look"],
      move_player_status_only: ["flying"],
      pong: ["pong"],
      resource_pack: ["resource_pack_receive"],
      set_carried_item: ["held_item_slot"],
    },
  },
};

/** What a version this new may not have: everything added after 1.20.2. */
const LATER = new Set(["cookie_request", "cookie_response", "store_cookie", "transfer", "select_known_packs", "chat_command_signed", "reset_score"]);

/** The packets a version must have, by state and direction. */
function names(protocol: number, state: "login" | "play", direction: "clientbound" | "serverbound") {
  const all: Record<string, string> = { ...NAMES[state][direction] };
  if (state === "play" && protocol >= SIGNED) {
    delete all.chat;
    if (protocol >= SESSIONS) {
      delete all.player_info;
      Object.assign(all, SIGNED_NAMES[direction]);
    } else {
      Object.assign(all, SIGNED_759_NAMES[direction]);
      if (protocol >= ACKNOWLEDGED) Object.assign(all, ACKNOWLEDGED_NAMES[direction]);
    }
  }
  return all;
}

type Table = Record<string, { protocol_id: number }>;

function table(entries: [string, number][]): Table {
  const sorted = [...entries].sort((a, b) => a[1] - b[1]);
  return Object.fromEntries(sorted.map(([name, id]) => [`minecraft:${name}`, { protocol_id: id }]));
}

async function packets(version: LegacyVersion): Promise<unknown> {
  const dir = path.join(cache, "minecraft-data", version.data);
  const source = JSON.parse(await readFile(path.join(dir, "protocol.json"), "utf8"));
  const mapped = (state: string, direction: "clientbound" | "serverbound"): Map<string, number> => {
    const types = source[state][direction === "clientbound" ? "toClient" : "toServer"].types;
    const mappings: Record<string, string> = types.packet[1][0].type[1].mappings;
    return new Map(Object.entries(mappings).map(([id, name]) => [name, Number(id)]));
  };
  const configured = (state: string, direction: "clientbound" | "serverbound"): Table => {
    const byName = mapped(state, direction);
    const found = Object.entries(CONFIGURED_NAMES[state]![direction]!).flatMap(([ours, theirs]) => {
      const id = theirs.map((name) => byName.get(name)).find((id) => id !== undefined);
      if (id !== undefined) return [[ours, id] as [string, number]];
      if (!LATER.has(ours)) throw new Error(`${version.data}: no ${state} ${direction} packet ${theirs}`);
      return [];
    });
    return table(found);
  };
  const ids = (state: "login" | "play", direction: "clientbound" | "serverbound"): Table => {
    if (version.protocol >= CONFIGURED) return configured(state, direction);
    const byName = mapped(state, direction);
    const required: [string, number][] = Object.entries(names(version.protocol, state, direction)).map(([theirs, ours]) => {
      const id = byName.get(theirs);
      if (id === undefined) throw new Error(`${version.data}: no ${state} ${direction} packet ${theirs}`);
      return [ours, id];
    });
    const optional: [string, number][] = Object.entries(OPTIONAL[state]?.[direction] ?? {}).flatMap(([theirs, ours]) => {
      const id = byName.get(theirs);
      return id === undefined ? [] : [[ours, id] as [string, number]];
    });
    return table([...required, ...optional]);
  };
  return {
    handshake: { serverbound: table([["intention", 0]]) },
    status: {
      clientbound: table([["status_response", 0], ["pong_response", 1]]),
      serverbound: table([["status_request", 0], ["ping_request", 1]]),
    },
    login: { clientbound: ids("login", "clientbound"), serverbound: ids("login", "serverbound") },
    ...(version.protocol >= CONFIGURED
      ? { configuration: { clientbound: configured("configuration", "clientbound"), serverbound: configured("configuration", "serverbound") } }
      : {}),
    play: { clientbound: ids("play", "clientbound"), serverbound: ids("play", "serverbound") },
  };
}

async function entries(jar: string): Promise<string[]> {
  return (await run("jar", ["tf", jar], { maxBuffer: 64 * 1024 * 1024 })).stdout.split(/\r?\n/);
}

async function extract(jar: string, entry: string, into: string): Promise<string> {
  await run("jar", ["xf", path.resolve(jar), entry], { cwd: into });
  return path.join(into, entry);
}

/** From `en_us.lang` (`key=value` lines, up to 1.12.2) or `en_us.json`. */
async function english(jar: string): Promise<Record<string, string>> {
  const scratch = await mkdtemp(path.join(tmpdir(), "mvmcc-lang-"));
  try {
    let source = jar;
    let listing = await entries(source);
    // From 1.18 the download is a bundle with the server jar inside.
    const inner = listing.find((name) => /^META-INF\/versions\/.+\.jar$/.test(name));
    if (inner) {
      source = await extract(jar, inner, scratch);
      listing = await entries(source);
    }
    const entry = listing.find((name) => /^assets\/minecraft\/lang\/en_us\.(lang|json)$/i.test(name));
    if (!entry) throw new Error(`${jar}: no English`);
    const text = await readFile(await extract(source, entry, scratch), "utf8");
    if (entry.endsWith(".json")) return JSON.parse(text);
    const lines = text.split(/\r?\n/).filter((line) => line.includes("=") && !line.startsWith("#"));
    return Object.fromEntries(lines.map((line) => [line.slice(0, line.indexOf("=")), line.slice(line.indexOf("=") + 1)]));
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
}

/** The command argument parsers by id, from the server's own data generator. */
async function argumentTypes(jar: string): Promise<string[]> {
  const scratch = await mkdtemp(path.join(tmpdir(), "mvmcc-reports-"));
  try {
    const args = ["-DbundlerMainClass=net.minecraft.data.Main", "-jar", path.resolve(jar), "--reports"];
    await run("java", args, { cwd: scratch, maxBuffer: 64 * 1024 * 1024 });
    const report = path.join(scratch, "generated", "reports", "registries.json");
    const registries = JSON.parse(await readFile(report, "utf8"));
    const entries: Record<string, { protocol_id: number }> = registries["minecraft:command_argument_type"].entries;
    return Object.entries(entries)
      .sort((a, b) => a[1].protocol_id - b[1].protocol_id)
      .map(([name]) => name);
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
}

async function main(): Promise<void> {
  const indexPath = path.join(core, "protocol-data", "index.json");
  const index = JSON.parse(await readFile(indexPath, "utf8"));
  for (const version of [...FAMILY, ...TABLED]) {
    const out = path.join(core, "protocol-data", String(version.protocol));
    await mkdir(out, { recursive: true });
    const lang = await english(path.join(cache, `vanilla-${version.version}.jar`));
    await writeFile(path.join(out, "packets.json"), `${JSON.stringify(await packets(version), null, 2)}\n`);
    await writeFile(path.join(out, "en_us.json"), `${JSON.stringify(lang, null, 2)}\n`);
    if (version.protocol >= SIGNED) {
      const types = await argumentTypes(path.join(cache, `vanilla-${version.version}.jar`));
      await writeFile(path.join(out, "argument_types.json"), `${JSON.stringify(types, null, 2)}\n`);
    }
    index.protocols = index.protocols.filter((entry: { protocol: number }) => entry.protocol !== version.protocol);
    index.protocols.push({
      protocol: version.protocol,
      versions: version.releases,
      java: version.protocol >= 766 ? 21 : version.protocol >= SIGNED ? 17 : 8,
      stable: true,
      data_source: "minecraft-data",
      server_jar_sha1: version.sha1,
    });
    console.log(`${version.protocol} (${version.releases.join(", ")}): ${Object.keys(lang).length} lines of English`);
  }
  index.protocols.sort((a: { protocol: number }, b: { protocol: number }) => a.protocol - b.protocol);
  await writeFile(indexPath, `${JSON.stringify(index, null, 2)}\n`);
}

main().catch((err: unknown) => {
  console.error(err);
  process.exitCode = 1;
});
