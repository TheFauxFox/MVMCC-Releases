// Brings Core up to a new Minecraft release with nobody watching, or says why it can't.
//
// Data is generated from the server jar, the newest crate is tried against that real
// server, and if everything passes the data is committed and pushed. Otherwise nothing
// is changed and an issue says what differs and which check failed first.
//
//   update.ts                     the next release Core lacks, if there is one
//   update.ts --force             try again although an issue is already open
//   update.ts --dry-run           no commit, push, issue or alert
//   update.ts --dry-run --release 26.4    rehearse on a release Core already has
//   update.ts --test-alert        open a test issue and send its email, nothing else
import { spawn } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { CORE, fetchJar, jarUrl, type Release } from "../servers/vanilla.ts";
import { compare, usedNames } from "./layout-diff.ts";
import { compareVersions, selectRelease } from "./watch.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const parent = path.resolve(root, "..");
const ui = path.join(parent, "MVMCC-UI");
const MANIFEST = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const CHECK_TIMEOUT = 20 * 60_000;

const dryRun = process.argv.includes("--dry-run");
const force = process.argv.includes("--force");
const asked = process.argv.includes("--release") ? process.argv[process.argv.indexOf("--release") + 1] : undefined;

interface Index {
  protocols: { protocol: number; versions: string[]; server_jar_sha1: string }[];
}

type Tables = Record<string, Record<string, Record<string, { protocol_id: number }>>>;

const titles = {
  failed: (version: string) => `Update to ${version} needs a hand`,
  noted: (version: string) => `Update to ${version} is in: worth a look`,
};

async function main(): Promise<void> {
  if (process.argv.includes("--test-alert")) {
    const file = await writeReport("test-alert", "A test. Nothing is wrong, and this issue can be closed.\n");
    await raise("Update pipeline: test alert", file);
    console.log("update: test alert sent");
    return;
  }
  // Before looking for a release: a machine left alone would be working from old files.
  if (!dryRun) await sync();
  const release = await pickRelease();
  if (!release) {
    console.log("update: no new release");
    return;
  }
  if (!dryRun && !force && (await openIssue(titles.failed(release.version)))) {
    console.log(`update: ${release.version} is waiting on its open issue (--force tries again)`);
    return;
  }
  console.log(`update: ${release.version}`);
  const report: string[] = [];
  let passed = false;
  let notes = false;
  let touched = false;
  try {
    await preflight();
    const before = await readIndex();
    const previous = previousRelease(before, release.version);
    touched = true;
    await check("generate data", process.execPath, ["--experimental-strip-types", "runner/datagen.ts"], root, {
      MVMCC_VANILLA_VERSION: release.version,
      MVMCC_VANILLA_SHA1: release.sha1,
      MVMCC_VANILLA_URL: release.url,
      MVMCC_JAVA: String(release.java),
    });
    const after = await readIndex();
    const entry = after.protocols.find((item) => item.versions.includes(release.version));
    if (!entry) throw new Error(`datagen did not list ${release.version}`);
    report.push(`Release ${release.version}, protocol ${entry.protocol}. Compared with ${previous.version}.`);

    const found = await differences(previous, { ...release, protocol: entry.protocol });
    report.push(...found.report);
    notes = found.notes;

    const env = { MVMCC_VANILLA_VERSION: release.version };
    await check("Core tests", "cargo", ["test", "--workspace", "--all-features"], CORE);
    await check("Core clippy", "cargo", ["clippy", "--workspace", "--all-targets", "--all-features", "--", "-D", "warnings"], CORE);
    for (const target of ["vanilla", "canaries", "online", "afk", "transfer"]) {
      await check(`server test: ${target}`, process.execPath, ["--experimental-strip-types", `runner/${target}.ts`], root, env);
    }
    await check("UI tests", "cargo", ["test"], ui);

    if (found.blockers.length > 0) {
      report.unshift("**Not committed**, although every test passed. The reasons are listed first below.");
    } else {
      passed = true;
      if (!dryRun) await publish(release.version, entry.protocol);
    }
  } catch (err) {
    report.unshift(`**Failed:** ${err instanceof Error ? err.message : String(err)}`);
  } finally {
    if (touched && (dryRun || !passed)) await restore();
  }

  const title = (passed ? titles.noted : titles.failed)(release.version);
  const body = `${report.join("\n\n")}\n`;
  const file = await writeReport(release.version, `# ${passed ? "Passed" : title}\n\n${body}`);
  console.log(`update: ${release.version} ${passed ? "passed" : "failed"}, report in ${file}`);
  if (!dryRun && (!passed || notes)) await raise(title, file);
  if (!passed) process.exitCode = 1;
}

async function writeReport(name: string, text: string): Promise<string> {
  const file = path.join(root, "results", "update", `${name}.md`);
  await mkdir(path.dirname(file), { recursive: true });
  await writeFile(file, text);
  return file;
}

/** Brings the parent and the submodules to the newest `main`. */
async function sync(): Promise<void> {
  for (const repo of [parent, CORE, ui, root]) {
    // The parent may hold uncommitted work of its own; only its pointers are touched.
    if (repo !== parent) {
      const dirty = await output("git", ["status", "--porcelain"], repo);
      if (dirty.trim()) throw new Error(`${repo} has uncommitted changes:\n${dirty}`);
    }
    const branch = (await output("git", ["branch", "--show-current"], repo)).trim();
    // A fresh clone leaves submodules on no branch at all.
    if (!branch) await output("git", ["checkout", "-q", "main"], repo);
    else if (branch !== "main") throw new Error(`${repo} is on ${branch}, not main`);
    // Not `pull`: where it is set to rebase, uncommitted work in the parent stops it.
    await output("git", ["fetch", "-q", "--no-recurse-submodules", "origin", "main"], repo);
    await output("git", ["merge", "-q", "--ff-only", "FETCH_HEAD"], repo);
  }
}

async function pickRelease(): Promise<Release | null> {
  const manifest = (await getJson(MANIFEST)) as { versions: { id: string; type: string; url: string }[] };
  const known = (await readIndex()).protocols.flatMap((entry) => entry.versions);
  const picked = asked ? manifest.versions.find((item) => item.id === asked) : selectRelease(manifest.versions, known);
  if (asked && !picked) throw new Error(`no release called ${asked}`);
  if (!picked) return null;
  const detail = (await getJson(picked.url)) as {
    downloads: { server: { sha1: string; url: string } };
    javaVersion: { majorVersion: number };
  };
  const { sha1, url } = detail.downloads.server;
  return { version: picked.id, protocol: 0, java: detail.javaVersion.majorVersion, sha1, url };
}

function previousRelease(index: Index, version: string): Release {
  const older = index.protocols
    .flatMap((entry) => entry.versions.map((name) => ({ name, entry })))
    .filter((item) => compareVersions(item.name, version) < 0)
    .sort((a, b) => compareVersions(a.name, b.name))
    .at(-1);
  if (!older) throw new Error(`nothing older than ${version} to compare with`);
  // The index keeps one hash per protocol: that of its last release.
  const name = older.entry.versions.at(-1)!;
  const sha1 = older.entry.server_jar_sha1;
  return { version: name, protocol: older.entry.protocol, java: 0, sha1, url: jarUrl(sha1) };
}

/** What changed since the previous release, and what rules the update out regardless of tests. */
async function differences(
  previous: Release,
  next: Release,
): Promise<{ report: string[]; blockers: string[]; notes: boolean }> {
  const read = async <T>(protocol: number, file: string): Promise<T> =>
    JSON.parse(await readFile(path.join(CORE, "protocol-data", String(protocol), file), "utf8")) as T;
  const used = await usedNames();
  const older = await read<Tables>(previous.protocol, "packets.json");
  const newer = await read<Tables>(next.protocol, "packets.json");
  const names = (tables: Tables) =>
    Object.entries(tables).flatMap(([state, directions]) =>
      Object.entries(directions).flatMap(([direction, packets]) =>
        Object.keys(packets).map((name) => `${state} ${direction} ${name.replace("minecraft:", "")}`),
      ),
    );
  const was = new Set(names(older));
  const is = new Set(names(newer));
  const removed = [...was].filter((name) => !is.has(name));
  const added = [...is].filter((name) => !was.has(name));
  const parsersWere = await read<string[]>(previous.protocol, "argument_types.json");
  const parsersAre = await read<string[]>(next.protocol, "argument_types.json");
  const newParsers = parsersAre.filter((name) => !parsersWere.includes(name));

  const blockers = [
    ...removed.filter((name) => used.has(name.split(" ")[2]!)).map((name) => `a packet the client uses is gone: ${name}`),
    ...newParsers.map((name) => `new command argument parser: ${name}`),
  ];
  await fetchJar(path.join(root, ".cache"), previous);
  await fetchJar(path.join(root, ".cache"), next);
  const code = await compare(previous.version, next.version);

  const report: string[] = [];
  const list = (heading: string, lines: string[]) => {
    if (lines.length > 0) report.push(`## ${heading}\n${bullets(lines)}`);
  };
  list("Rules out an automatic update", blockers);
  list("Packets added", added);
  list("Packets removed or renamed", removed);
  list(`Packets the client uses whose server code changed (${code.packets.length} of ${code.looked})`, code.packets);
  list("Command tree readers that changed", code.parsers);
  list("Shared code that changed", code.shared);
  // Rewritten code is not proof of a new layout, so it is reported rather than refused.
  return { report, blockers, notes: added.length > 0 || code.packets.length > 0 };
}

async function preflight(): Promise<void> {
  // The data has to be clean, so that it can be put back.
  const dirty = await output("git", ["status", "--porcelain", "protocol-data"], CORE);
  if (dirty.trim()) throw new Error(`Core's data has uncommitted changes:\n${dirty}`);
}

/** Puts the data back. Only reached after `preflight` found it clean. */
async function restore(): Promise<void> {
  await output("git", ["checkout", "-q", "--", "protocol-data"], CORE);
  await output("git", ["clean", "-fdq", "--", "protocol-data"], CORE);
}

async function publish(version: string, protocol: number): Promise<void> {
  const message = `Add ${version} (protocol ${protocol}) by the update pipeline\n\nData generated from the server jar; Core, UI and server tests passed.`;
  await output("git", ["add", "protocol-data"], CORE);
  if ((await output("git", ["status", "--porcelain"], CORE)).trim()) {
    await commit(CORE, message, []);
  }
  await output("git", ["push", "origin", "main"], CORE);
  // Only the pointer: anything else uncommitted in the parent stays where it is.
  await output("git", ["add", "MVMCC-Core"], parent);
  if ((await output("git", ["status", "--porcelain", "MVMCC-Core"], parent)).trim()) {
    await commit(parent, message, ["MVMCC-Core"]);
  }
  await output("git", ["push", "origin", "main"], parent);
}

/** Commits as whoever made the repository's last commit, not the machine's global identity. */
async function commit(repo: string, message: string, paths: string[]): Promise<void> {
  const [name, email] = (await output("git", ["log", "-1", "--format=%an%n%ae"], repo)).trim().split("\n");
  const identity = ["-c", `user.name=${name}`, "-c", `user.email=${email}`];
  await output("git", [...identity, "commit", "-q", "-m", message, "--", ...paths], repo);
}

async function openIssue(title: string): Promise<boolean> {
  const text = await output("gh", ["issue", "list", "--state", "open", "--limit", "100", "--json", "title"], CORE);
  return (JSON.parse(text) as { title: string }[]).some((issue) => issue.title === title);
}

/**
 * An issue holds the report. GitHub says nothing about your own issues, so a workflow
 * that fails on purpose is started too: that is what sends the email.
 */
async function raise(title: string, file: string): Promise<void> {
  const url = (await openIssue(title))
    ? ""
    : (await output("gh", ["issue", "create", "--title", title, "--body-file", file], CORE)).trim();
  await output("gh", ["workflow", "run", "alert.yml", "-f", `title=${title}`, "-f", `url=${url}`], parent);
}

/** Runs one check; its first failure ends the update, with the end of its output. */
async function check(
  label: string,
  command: string,
  args: string[],
  cwd: string,
  env: Record<string, string> = {},
): Promise<void> {
  const started = Date.now();
  const { code, text } = await run(command, args, cwd, env);
  console.log(`update: ${label} ${code === 0 ? "pass" : "FAIL"} (${Math.round((Date.now() - started) / 1000)}s)`);
  if (code !== 0) {
    throw new Error(`${label} (exit ${code})\n\n\`\`\`\n${text.slice(-6000)}\n\`\`\``);
  }
}

async function output(command: string, args: string[], cwd: string): Promise<string> {
  const { code, text, stdout } = await run(command, args, cwd, {});
  if (code !== 0) throw new Error(`${command} ${args.join(" ")} in ${cwd} exited ${code}\n${text.slice(-2000)}`);
  return stdout;
}

function run(
  command: string,
  args: string[],
  cwd: string,
  env: Record<string, string>,
): Promise<{ code: number | null; text: string; stdout: string }> {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, {
      cwd,
      env: { ...process.env, ...env },
      stdio: ["ignore", "pipe", "pipe"],
      timeout: CHECK_TIMEOUT,
    });
    let text = "";
    let stdout = "";
    child.stdout?.on("data", (chunk: Buffer) => {
      stdout += chunk.toString("utf8");
      text += chunk.toString("utf8");
    });
    child.stderr?.on("data", (chunk: Buffer) => {
      text += chunk.toString("utf8");
    });
    child.once("error", reject);
    child.once("close", (code) => resolve({ code, text, stdout }));
  });
}

async function readIndex(): Promise<Index> {
  return JSON.parse(await readFile(path.join(CORE, "protocol-data", "index.json"), "utf8")) as Index;
}

async function getJson(url: string): Promise<unknown> {
  const response = await fetch(url, { headers: { "User-Agent": "mvmcc-ci/0.1" } });
  if (!response.ok) throw new Error(`${url} returned ${response.status}`);
  return response.json();
}

function bullets(lines: string[]): string {
  return lines.map((line) => `- ${line}`).join("\n");
}

main().catch(async (err: unknown) => {
  console.error(err);
  process.exitCode = 1;
  if (dryRun) return;
  // It never got as far as a release: that has to be heard about too.
  const text = `\`\`\`\n${err instanceof Error ? err.message : String(err)}\n\`\`\`\n`;
  const file = await writeReport("could-not-run", text);
  await raise("Update pipeline could not run", file).catch((again: unknown) => console.error(again));
});
