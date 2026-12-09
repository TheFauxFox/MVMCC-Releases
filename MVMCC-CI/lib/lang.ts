// Language data for MVMCC-Core's protocol-data/<protocol>/:
// - en_us.json: English, from the server jar (the only place Mojang ships it).
// - languages.json: every other locale's code and display name, from the version's
//   asset index. Core bakes this list in; the UI downloads a locale only when the
//   user picks it.

import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import path from "node:path";

const userAgent = "mvmcc-ci/0.1 (https://github.com/mvmcc)";
const manifestUrl = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const objectsUrl = "https://resources.download.minecraft.net";
const englishEntry = "assets/minecraft/lang/en_us.json";
const parallel = 8;

type Lang = Record<string, string>;

/** `entry` path inside the extracted server jar, for `jar xf`. */
export const ENGLISH_ENTRY = englishEntry;

/** Reads an extracted en_us.json and returns it with keys sorted. */
export async function readEnglish(extractedRoot: string): Promise<Lang> {
  const lang = JSON.parse(await readFile(path.join(extractedRoot, englishEntry), "utf8")) as Lang;
  return sortKeys(lang);
}

/** `{ code: "Deutsch (Deutschland)" }` for every locale in the version's asset index. */
export async function languageList(version: string): Promise<Lang> {
  const manifest = (await getJson(manifestUrl)) as { versions: { id: string; url: string }[] };
  const entry = manifest.versions.find((v) => v.id === version);
  if (!entry) {
    throw new Error(`version ${version} is not in the manifest`);
  }
  const meta = (await getJson(entry.url)) as { assetIndex: { url: string } };
  const index = (await getJson(meta.assetIndex.url)) as {
    objects: Record<string, { hash: string; size: number }>;
  };
  const locales = Object.entries(index.objects)
    .filter(([name]) => /^minecraft\/lang\/[a-z0-9_]+\.json$/.test(name))
    .map(([name, object]) => ({ code: path.basename(name, ".json"), hash: object.hash }));
  const names: Lang = {};
  for (let i = 0; i < locales.length; i += parallel) {
    await Promise.all(
      locales.slice(i, i + parallel).map(async ({ code, hash }) => {
        const lang = await getAsset(hash);
        const name = lang["language.name"] ?? code;
        const region = lang["language.region"];
        names[code] = region ? `${name} (${region})` : name;
      }),
    );
  }
  return sortKeys(names);
}

/** Keys that differ between two language tables, for check-current. */
export function langMismatch(committed: Lang, fresh: Lang): string | null {
  for (const [key, value] of Object.entries(committed)) {
    if (fresh[key] !== value) {
      return `${key}: committed ${JSON.stringify(value)} jar ${JSON.stringify(fresh[key])}`;
    }
  }
  for (const key of Object.keys(fresh)) {
    if (!(key in committed)) {
      return `${key} is only in the jar`;
    }
  }
  return null;
}

async function getAsset(hash: string): Promise<Lang> {
  const response = await fetch(`${objectsUrl}/${hash.slice(0, 2)}/${hash}`, {
    headers: { "User-Agent": userAgent },
  });
  if (!response.ok) {
    throw new Error(`asset ${hash} returned ${response.status}`);
  }
  const bytes = Buffer.from(await response.arrayBuffer());
  const actual = createHash("sha1").update(bytes).digest("hex");
  if (actual !== hash) {
    throw new Error(`asset ${hash} has sha1 ${actual}`);
  }
  return JSON.parse(bytes.toString("utf8")) as Lang;
}

async function getJson(url: string): Promise<unknown> {
  const response = await fetch(url, { headers: { "User-Agent": userAgent } });
  if (!response.ok) {
    throw new Error(`${url} returned ${response.status}`);
  }
  return response.json();
}

function sortKeys(lang: Lang): Lang {
  const out: Lang = {};
  for (const key of Object.keys(lang).sort()) {
    out[key] = lang[key];
  }
  return out;
}
