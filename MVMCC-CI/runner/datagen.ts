import { spawn } from "node:child_process";
import { appendFileSync } from "node:fs";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { ENGLISH_ENTRY, langMismatch, languageList, readEnglish } from "../lib/lang.ts";
import { ensureJar, javaMajor, VANILLA } from "../servers/vanilla.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");

interface IndexFile {
  protocols: {
    protocol: number;
    family?: number;
    versions: string[];
    java: number;
    stable: boolean;
    data_source: string;
    server_jar_sha1: string;
  }[];
}

async function main(): Promise<void> {
  if (process.argv.includes("--check-current")) {
    await checkCurrent();
    return;
  }
  const pinned = VANILLA;
  const java = VANILLA.java;
  const found = await javaMajor();
  if (found !== java) {
    throw new Error(`Java ${java} is required, found ${found}`);
  }
  const jar = await ensureJar(path.join(root, ".cache"));
  const work = path.join(root, "work", `datagen-${pinned.version}`);
  await mkdir(work, { recursive: true });
  const { protocol, inner } = await protocolOf(jar, pinned.version, work);
  const packets = await reports(jar, work);
  const argumentTypes = await argumentTypeList(work);
  const english = await extractEnglish(inner, work);
  // Only the newest version's list is used, to offer chat languages.
  const languages = process.argv.includes("--no-languages") ? null : await languageList(pinned.version);
  const indexPath = path.join(core, "protocol-data", "index.json");
  const index = JSON.parse(await readFile(indexPath, "utf8")) as IndexFile;
  const existing = index.protocols.find((entry) => entry.protocol === protocol);
  if (existing) {
    if (!existing.versions.includes(pinned.version)) {
      existing.versions.push(pinned.version);
    }
    existing.java = java;
    existing.server_jar_sha1 = pinned.sha1;
  } else {
    // Spoken by the newest crate until its tests say otherwise.
    const newest = index.protocols.reduce((a, b) => (b.protocol > a.protocol ? b : a));
    const family = protocol > newest.protocol ? newest.family : undefined;
    index.protocols.push({
      protocol,
      ...(family ? { family } : {}),
      versions: [pinned.version],
      java,
      stable: true,
      data_source: "reports",
      server_jar_sha1: pinned.sha1,
    });
  }
  const packetPath = path.join(core, "protocol-data", String(protocol), "packets.json");
  await mkdir(path.dirname(packetPath), { recursive: true });
  await writeFile(packetPath, `${JSON.stringify(packets, null, 2)}\n`);
  const dataDir = path.dirname(packetPath);
  await writeFile(path.join(dataDir, "en_us.json"), `${JSON.stringify(english, null, 2)}\n`);
  if (languages) await writeFile(path.join(dataDir, "languages.json"), `${JSON.stringify(languages, null, 2)}\n`);
  await writeFile(path.join(dataDir, "argument_types.json"), `${JSON.stringify(argumentTypes, null, 2)}\n`);
  await writeFile(indexPath, `${JSON.stringify(index, null, 2)}\n`);
  const scenario = protocol === VANILLA.protocol ? "run" : "skip";
  setOutput("scenario", scenario);
  setOutput("protocol", String(protocol));
  setOutput("id_only", "true");
  console.log(
    `datagen version=${pinned.version} protocol=${protocol} scenario=${scenario} ` +
      `english=${Object.keys(english).length} languages=${languages ? Object.keys(languages).length : "skipped"} ` +
      `argument_types=${argumentTypes.length}`,
  );
}

async function checkCurrent(): Promise<void> {
  const found = await javaMajor();
  if (found !== VANILLA.java) {
    throw new Error(`Java ${VANILLA.java} is required, found ${found}`);
  }
  const jar = await ensureJar(path.join(root, ".cache"));
  const work = path.join(root, "work", "datagen-check");
  await mkdir(work, { recursive: true });
  const { protocol, inner } = await protocolOf(jar, VANILLA.version, work);
  if (protocol !== VANILLA.protocol) {
    throw new Error(`${VANILLA.version} reports protocol ${protocol}, expected ${VANILLA.protocol}`);
  }
  const fresh = await reports(jar, work);
  const committed = JSON.parse(await readFile(path.join(core, "protocol-data", String(VANILLA.protocol), "packets.json"), "utf8")) as unknown;
  const mismatch = firstMismatch(collectIds(committed), collectIds(fresh));
  if (mismatch) {
    throw new Error(`reports differ from protocol-data/${VANILLA.protocol}/packets.json at ${mismatch}`);
  }
  const argumentTypes = await argumentTypeList(work);
  const committedTypes = JSON.parse(
    await readFile(path.join(core, "protocol-data", String(VANILLA.protocol), "argument_types.json"), "utf8"),
  ) as string[];
  const typeDiff = argumentTypes.findIndex((name, i) => committedTypes[i] !== name);
  if (typeDiff >= 0 || committedTypes.length !== argumentTypes.length) {
    throw new Error(
      `registries differ from protocol-data/${VANILLA.protocol}/argument_types.json at ${typeDiff >= 0 ? typeDiff : argumentTypes.length}`,
    );
  }
  const english = await extractEnglish(inner, work);
  const committedEnglish = JSON.parse(
    await readFile(path.join(core, "protocol-data", String(VANILLA.protocol), "en_us.json"), "utf8"),
  ) as Record<string, string>;
  const langDiff = langMismatch(committedEnglish, english);
  if (langDiff) {
    throw new Error(`jar en_us.json differs from protocol-data/${VANILLA.protocol}/en_us.json at ${langDiff}`);
  }
  console.log(`datagen check-current pass protocol=${VANILLA.protocol}`);
}

/** The protocol number, and the extracted inner server jar (relative to `work`). */
async function protocolOf(
  jar: string,
  version: string,
  work: string,
): Promise<{ protocol: number; inner: string }> {
  const listing = await run("jar", ["tf", jar], work);
  const inner = listing.split(/\r?\n/).find((line) => line.endsWith(`server-${version}.jar`));
  if (!inner) {
    throw new Error(`bundle has no server-${version}.jar`);
  }
  await run("jar", ["xf", jar, inner], work);
  await run("jar", ["xf", path.join(work, inner), "version.json"], work);
  const meta = JSON.parse(await readFile(path.join(work, "version.json"), "utf8")) as { protocol_version?: number };
  if (typeof meta.protocol_version !== "number") {
    throw new Error("version.json has no protocol_version");
  }
  return { protocol: meta.protocol_version, inner };
}

async function extractEnglish(inner: string, work: string): Promise<Record<string, string>> {
  await run("jar", ["xf", path.join(work, inner), ENGLISH_ENTRY], work);
  return readEnglish(work);
}

async function reports(jar: string, work: string): Promise<unknown> {
  const out = path.join(work, "generated");
  await mkdir(out, { recursive: true });
  await run("java", ["-DbundlerMainClass=net.minecraft.data.Main", "-jar", jar, "--reports", "--output", out], work);
  const file = path.join(out, "reports", "packets.json");
  return JSON.parse(await readFile(file, "utf8")) as unknown;
}

/**
 * Command argument parsers in protocol-id order, from the `reports` run's registries.json.
 * The commands packet names each parser by this id, and the ids move between versions.
 */
async function argumentTypeList(work: string): Promise<string[]> {
  const file = path.join(work, "generated", "reports", "registries.json");
  const registries = JSON.parse(await readFile(file, "utf8")) as Record<
    string,
    { entries: Record<string, { protocol_id: number }> }
  >;
  const registry = registries["minecraft:command_argument_type"];
  if (!registry) {
    throw new Error("registries.json has no minecraft:command_argument_type");
  }
  const names: string[] = [];
  for (const [name, entry] of Object.entries(registry.entries)) {
    if (names[entry.protocol_id] !== undefined) {
      throw new Error(`duplicate argument type id ${entry.protocol_id}`);
    }
    names[entry.protocol_id] = name;
  }
  if (names.some((name) => name === undefined) || names.length !== Object.keys(registry.entries).length) {
    throw new Error("argument type ids are not contiguous");
  }
  return names;
}

function collectIds(value: unknown): Map<string, number> {
  const ids = new Map<string, number>();
  if (!value || typeof value !== "object") {
    return ids;
  }
  for (const [state, directions] of Object.entries(value)) {
    if (!directions || typeof directions !== "object") {
      continue;
    }
    for (const [direction, packets] of Object.entries(directions)) {
      if (!packets || typeof packets !== "object") {
        continue;
      }
      for (const [name, body] of Object.entries(packets)) {
        const id = body && typeof body === "object" && "protocol_id" in body ? body.protocol_id : undefined;
        if (typeof id === "number") {
          ids.set(`${state}/${direction}/${name}`, id);
        }
      }
    }
  }
  return ids;
}

function firstMismatch(left: Map<string, number>, right: Map<string, number>): string | null {
  for (const [key, id] of left) {
    if (right.get(key) !== id) {
      return `${key} committed ${id} report ${right.get(key)}`;
    }
  }
  for (const key of right.keys()) {
    if (!left.has(key)) {
      return `${key} is only in the report`;
    }
  }
  return null;
}

function run(command: string, args: string[], cwd: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { cwd, stdio: ["ignore", "pipe", "pipe"] });
    let text = "";
    child.stdout?.on("data", (chunk: Buffer) => {
      text += chunk.toString("utf8");
    });
    child.stderr?.on("data", (chunk: Buffer) => {
      text += chunk.toString("utf8");
    });
    child.once("error", reject);
    child.once("exit", (code) => {
      if (code === 0) {
        resolve(text);
        return;
      }
      reject(new Error(`${command} ${args.join(" ")} exited ${code}\n${text.slice(-2000)}`));
    });
  });
}

function setOutput(name: string, value: string): void {
  const file = process.env.GITHUB_OUTPUT;
  if (!file) {
    return;
  }
  appendFileSync(file, `${name}=${value}\n`);
}

main().catch((err: unknown) => {
  console.error(err);
  process.exitCode = 1;
});
