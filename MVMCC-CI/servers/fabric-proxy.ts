import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";

/** Pinned FabricProxy-Lite v2.12.0 (26.3 on Modrinth). */
export const FABRIC_PROXY_LITE = {
  version: "2.12.0",
  sha1: "99cc28b39a7a8dd47c478341e13ff451678d5b4d",
  url: "https://cdn.modrinth.com/data/8dI2tmqs/versions/CsEpiziv/FabricProxy-Lite-2.12.0.jar",
  filename: "FabricProxy-Lite-2.12.0.jar",
};

/** Pinned Fabric API 0.168.0+26.3 (required by FabricProxy-Lite). */
export const FABRIC_API_26_3 = {
  version: "0.168.0+26.3",
  sha1: "fcbba93cdddf717dcd35238370f1798ebb7dae46",
  url: "https://cdn.modrinth.com/data/P7dR8mSH/versions/MkVuWdxf/fabric-api-0.168.0+26.3.jar",
  filename: "fabric-api-0.168.0+26.3.jar",
};

/** Pinned Fabric API 0.169.3+26.4. */
export const FABRIC_API_26_4 = {
  version: "0.169.3+26.4",
  sha1: "ede5bb9554c0e693211e94fd600bc047c40cc0f4",
  url: "https://cdn.modrinth.com/data/P7dR8mSH/versions/QTMtwM7B/fabric-api-0.169.3%2B26.4.jar",
  filename: "fabric-api-0.169.3+26.4.jar",
};

export async function ensureProxyMod(cacheDir: string): Promise<string> {
  return ensureMod(cacheDir, FABRIC_PROXY_LITE);
}

export async function ensureFabricApiMod(cacheDir: string): Promise<string> {
  return ensureMod(cacheDir, process.argv.includes("26.3") ? FABRIC_API_26_3 : FABRIC_API_26_4);
}

async function ensureMod(cacheDir: string, pin: { url: string; filename: string; sha1: string }): Promise<string> {
  await mkdir(cacheDir, { recursive: true });
  const dest = path.join(cacheDir, pin.filename);
  try {
    const existing = await readFile(dest);
    if (pin.sha1 && sha1(existing) === pin.sha1) {
      return dest;
    }
  } catch {
    // download
  }
  const response = await fetch(pin.url);
  if (!response.ok) {
    throw new Error(`mod download ${pin.url} ${response.status}`);
  }
  const bytes = Buffer.from(await response.arrayBuffer());
  const digest = sha1(bytes);
  if (pin.sha1 && digest !== pin.sha1) {
    throw new Error(`mod sha1 ${digest}, expected ${pin.sha1}`);
  }
  await writeFile(dest, bytes);
  return dest;
}

export async function writeFabricProxyConfig(dir: string, secret: string): Promise<void> {
  const configPath = path.join(dir, "config", "FabricProxy-Lite.toml");
  await mkdir(path.dirname(configPath), { recursive: true });
  await writeFile(
    configPath,
    // hackMessageChain stays at its default (false): it works around chat-chain errors
    // after a server switch, which would also hide them from this test.
    // FabricProxy-Lite reads these keys at the top level. Under a [general] table the
    // secret is never found and every login fails with "Secret check failed: Empty key".
    `hackOnlineMode = true
hackEarlySend = false
hackMessageChain = false
disconnectMessage = "This server requires you to connect with Velocity."
secret = "${secret}"
`,
  );
}

function sha1(bytes: Buffer): string {
  return createHash("sha1").update(bytes).digest("hex");
}