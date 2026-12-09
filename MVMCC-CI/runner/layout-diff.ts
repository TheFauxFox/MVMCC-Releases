// Which of the packets the client uses have changed code between two server jars
// (`layout-diff.ts 26.2 26.3`, jars from `.cache`; `--all` adds every changed class).
// A change is a packet to look at, not proof that its bytes changed: Mojang also
// rewrites readers without changing the format. For releases whose jars keep their
// class names (26.1 on).
import { execFile } from "node:child_process";
import { mkdir, mkdtemp, readdir, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const run = promisify(execFile);
const MAX = 256 * 1024 * 1024;

const core = process.env.MVMCC_CORE ?? path.resolve(root, "..", "MVMCC-Core");
/** The crate whose packet names say what the client uses: the newest protocol's. */
export async function newestCrate(): Promise<string> {
  const numbers = (await readdir(path.join(core, "crates"))).flatMap((name) => /^mvmcc-v(\d+)$/.exec(name)?.[1] ?? []);
  return path.join(core, "crates", `mvmcc-v${Math.max(...numbers.map(Number))}`, "src");
}

/** Where the protocol lives. Classes these refer to are compared too, one step out. */
const PROTOCOL = "net/minecraft/network/";
/** What reads the properties of each parser in the command tree. */
const PARSERS = "net/minecraft/commands/synchronization/";

/** Every class of a server jar, as disassembly, by name. */
async function classes(version: string, scratch: string): Promise<Map<string, string>> {
  const bundle = path.join(root, ".cache", `vanilla-${version}.jar`);
  const dir = path.join(scratch, version);
  await mkdir(dir, { recursive: true });
  const listing = (await run("jar", ["tf", bundle], { maxBuffer: MAX })).stdout.split(/\r?\n/);
  const inner = listing.find((name) => /^META-INF\/versions\/.+\.jar$/.test(name));
  if (!inner) throw new Error(`${version}: no server jar inside`);
  await run("jar", ["xf", bundle, inner], { cwd: dir });
  const server = path.join(dir, inner);
  const names = (await run("jar", ["tf", server], { maxBuffer: MAX })).stdout
    .split(/\r?\n/)
    .filter((name) => name.startsWith("net/minecraft/") && name.endsWith(".class"))
    .map((name) => name.slice(0, -".class".length));
  if (!names.some((name) => name.startsWith(PROTOCOL))) {
    throw new Error(`${version}: class names are obfuscated, nothing to compare by`);
  }
  const found = new Map<string, string>();
  const read = async (wanted: string[]) => {
    // Windows limits a command line to 32k characters.
    for (let at = 0; at < wanted.length; at += 150) {
      const batch = wanted.slice(at, at + 150);
      const args = ["-c", "-p", "-constants", "-classpath", server, ...batch];
      const text = (await run("javap", args, { maxBuffer: MAX })).stdout;
      const parts = text.split(/^Compiled from .*$/m).filter((part) => part.trim());
      if (parts.length !== batch.length) throw new Error(`${version}: javap gave ${parts.length} of ${batch.length}`);
      batch.forEach((name, i) => found.set(name, normalise(parts[i]!)));
    }
  };
  const protocol = names.filter((name) => name.startsWith(PROTOCOL) || name.startsWith(PARSERS));
  await read(protocol);
  const all = new Set(names);
  const used = new Set<string>();
  for (const text of found.values()) {
    for (const match of text.matchAll(/net\/minecraft\/[A-Za-z0-9_/$]+/g)) {
      if (all.has(match[0]) && !found.has(match[0])) used.add(match[0]);
    }
  }
  await read([...used].sort());
  return found;
}

/** Drops constant-pool numbers, byte offsets and the numbering of lambdas. */
function normalise(text: string): string {
  return text
    .split(/\r?\n/)
    .map((line) =>
      line
        .replace(/#\d+(,\s*\d+)?/g, "#")
        .replace(/^\s*\d+: /, "")
        .replace(/\b(goto|if\w*|ldc\w*)(\s+)\d+/g, "$1")
        .replace(/lambda\$([A-Za-z_]+)\$\d+/g, "lambda$$$1")
        .trim(),
    )
    .filter(Boolean)
    .join("\n");
}

/** Every `"minecraft:name"` the newest crate mentions. */
export async function usedNames(): Promise<Set<string>> {
  const found = new Set<string>();
  const crate = await newestCrate();
  const files = await readdir(crate, { recursive: true });
  for (const file of files.filter((name) => name.endsWith(".rs"))) {
    const text = await readFile(path.join(crate, file), "utf8");
    for (const match of text.matchAll(/"minecraft:([a-z_]+)"/g)) found.add(match[1]!);
  }
  return found;
}

/** Those names as the packet classes they would be. */
async function usedPackets(): Promise<Map<string, string>> {
  const found = new Map<string, string>();
  for (const name of await usedNames()) {
    const camel = name.replace(/(^|_)([a-z])/g, (_, __, letter: string) => letter.toUpperCase());
    for (const side of ["Clientbound", "Serverbound"]) found.set(`${side}${camel}Packet`, `${side.toLowerCase()} ${name}`);
  }
  return found;
}

/** What many packets share. A change in these is listed once, not under each packet. */
const SHARED: [string, RegExp][] = [
  ["byte readers and codecs", /network\/(codec\/|(Registry)?FriendlyByteBuf|VarInt|VarLong|Utf8String)/],
  ["text components", /network\/chat\/(contents\/|Component|MutableComponent|CommonComponents|Style|TextColor|ClickEvent|HoverEvent|ResolutionContext)/],
];
const shared = (name: string) => SHARED.some(([, pattern]) => pattern.test(name));

/** A packet's class and the network classes it is built from, the shared ones aside. */
function behind(start: string, all: Map<string, string>): string[] {
  const seen = new Set([start]);
  for (const name of seen) {
    for (const match of (all.get(name) ?? "").matchAll(/net\/minecraft\/network\/[A-Za-z0-9_/$]+/g)) {
      const next = match[0];
      // Other packets and the listeners that take them are not part of this one.
      if (all.has(next) && !shared(next) && !/Listener|Packet(Types)?$|Protocols$|Connection$/.test(next)) seen.add(next);
    }
  }
  return [...seen];
}

export interface Comparison {
  looked: number;
  /** One line per packet the client uses whose code changed. */
  packets: string[];
  /** Changed command-tree parser classes. */
  parsers: string[];
  /** What many packets share, where it changed. */
  shared: string[];
  /** Every changed, added or removed class. */
  all: string[];
}

export async function compare(from: string, to: string): Promise<Comparison> {
  const scratch = await mkdtemp(path.join(tmpdir(), "mvmcc-layout-"));
  try {
    const older = await classes(from, scratch);
    const newer = await classes(to, scratch);
    const differs = (name: string) => older.get(name) !== newer.get(name);
    const short = (name: string) => name.replace("net/minecraft/", "");
    const every = [...new Set([...older.keys(), ...newer.keys()])];
    const wanted = await usedPackets();
    const packets: string[] = [];
    let looked = 0;
    for (const name of every) {
      const packet = wanted.get(path.posix.basename(name));
      if (!packet || !name.startsWith(PROTOCOL)) continue;
      looked++;
      const parts = [...new Set([...behind(name, older), ...behind(name, newer)])].filter(differs);
      if (parts.length > 0) packets.push(`${packet}: ${parts.map((part) => path.posix.basename(part)).sort().join(", ")}`);
    }
    const shared = SHARED.flatMap(([what, pattern]) => {
      const names = every.filter((name) => pattern.test(name) && differs(name));
      return names.length > 0 ? [`${what}: ${names.length} classes changed`] : [];
    });
    return {
      looked,
      packets: packets.sort(),
      parsers: every.filter((name) => name.startsWith(PARSERS) && differs(name)).map(short).sort(),
      shared,
      all: every.filter(differs).map(short).sort(),
    };
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
}

async function main(): Promise<void> {
  const [from, to] = process.argv.slice(2).filter((arg) => arg !== "--all");
  if (!from || !to) throw new Error("usage: layout-diff.ts <older> <newer>");
  const found = await compare(from, to);
  console.log(`${from} -> ${to}: ${found.packets.length} of the ${found.looked} packets the client uses have changed code`);
  for (const line of found.packets) console.log(`  ${line}`);
  for (const line of found.parsers) console.log(`command parser changed: ${line}`);
  for (const line of found.shared) console.log(`shared ${line}`);
  if (process.argv.includes("--all")) {
    console.log(`every changed, added or removed class (${found.all.length})`);
    for (const name of found.all) console.log(`  ${name}`);
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  main().catch((err: unknown) => {
    console.error(err instanceof Error ? err.message : err);
    process.exitCode = 1;
  });
}
