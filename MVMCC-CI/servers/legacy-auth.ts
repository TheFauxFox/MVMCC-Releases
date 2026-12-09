// Pointing a 1.8 server at mock-services. Its authlib has no setting for that (the
// discovery host came much later): the hasJoined address is a constant in one class.
// A copy of the jar gets that constant rewritten, using the JDK's own `jar` tool.
// The server jar is unsigned, so the changed class still loads.
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFile, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";

const CLASS = "com/mojang/authlib/yggdrasil/YggdrasilMinecraftSessionService.class";
const HAS_JOINED = "https://sessionserver.mojang.com/session/minecraft/hasJoined";

/** A class-file UTF-8 constant: tag 1, two-byte length, bytes. */
function constant(text: string): Buffer {
  const bytes = Buffer.from(text, "utf8");
  const head = Buffer.from([1, bytes.length >> 8, bytes.length & 0xff]);
  return Buffer.concat([head, bytes]);
}

/** Writes `out`, a copy of `jar` that asks `verifyUrl` who has joined. */
export async function pointAtMock(jar: string, out: string, verifyUrl: string): Promise<void> {
  const work = `${out}.classes`;
  await rm(work, { recursive: true, force: true });
  await mkdir(work, { recursive: true });
  await jarTool(["xf", path.resolve(jar), CLASS], work);
  const file = path.join(work, CLASS);
  const original = await readFile(file);
  const from = constant(HAS_JOINED);
  const at = original.indexOf(from);
  if (at < 0 || original.indexOf(from, at + 1) >= 0) {
    throw new Error(`expected exactly one ${HAS_JOINED} in ${CLASS}`);
  }
  await writeFile(file, Buffer.concat([original.subarray(0, at), constant(verifyUrl), original.subarray(at + from.length)]));
  await copyFile(jar, out);
  await jarTool(["uf", path.resolve(out), CLASS], work);
  await rm(work, { recursive: true, force: true });
}

/**
 * From 1.16 authlib takes its addresses as properties, each of which has to be set.
 * 1.20 also fetches the key that signs player certificates from the services host.
 */
export function mockHosts(origin: string): string[] {
  return ["auth", "account", "services", "session", "profiles"].map((api) => `-Dminecraft.api.${api}.host=${origin}/${api}`);
}

/**
 * For 1.19 to 1.19.4, whose authlib has Mojang's signing key built in: writes `out`, a
 * copy of the server bundle that trusts `certificateKey` (SPKI DER, base64) instead.
 * The bundle checks each library against a list of hashes, so that is updated too.
 */
export async function trustMock(jar: string, out: string, certificateKey: string): Promise<void> {
  const work = `${out}.key`;
  await rm(work, { recursive: true, force: true });
  await mkdir(work, { recursive: true });
  const list = "META-INF/libraries.list";
  await jarTool(["xf", path.resolve(jar), list], work);
  const lines = (await readFile(path.join(work, list), "utf8")).split("\n");
  const at = lines.findIndex((line) => line.includes("com.mojang:authlib:"));
  const [, id, file] = (lines[at] ?? "").split("\t");
  if (!id || !file) throw new Error(`${jar}: no authlib in ${list}`);
  const library = `META-INF/libraries/${file.trim()}`;
  await jarTool(["xf", path.resolve(jar), library], work);
  const key = "yggdrasil_session_pubkey.der";
  await writeFile(path.join(work, key), Buffer.from(certificateKey, "base64"));
  await jarTool(["uf", library, key], work);
  const hash = createHash("sha256").update(await readFile(path.join(work, library))).digest("hex");
  lines[at] = [hash, id, file].join("\t");
  await writeFile(path.join(work, list), lines.join("\n"));
  await copyFile(jar, out);
  await jarTool(["uf", path.resolve(out), list, library], work);
  await rm(work, { recursive: true, force: true });
}

function jarTool(args: string[], cwd: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn("jar", args, { cwd, stdio: "inherit" });
    child.once("error", reject);
    child.once("exit", (code) => (code === 0 ? resolve() : reject(new Error(`jar ${args[0]} exited ${code}`))));
  });
}
