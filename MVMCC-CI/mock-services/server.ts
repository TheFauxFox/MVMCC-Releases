import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { createHash, generateKeyPairSync, sign, type KeyObject } from "node:crypto";

export interface JoinRequest {
  accessToken: string;
  selectedProfile: string;
  serverId: string;
}

export interface VerifyRequest {
  username: string;
  serverId: string;
  found: boolean;
}

export interface MockServices {
  origin: string;
  discoveryUrl: string;
  joins: JoinRequest[];
  verifies: VerifyRequest[];
  /** The key that signs player certificates (SPKI DER, base64), as in /publickeys. */
  certificateKey: string;
  close(): Promise<void>;
}

/** The offline-mode UUID Core uses for a name, as 32 hex digits. */
export function profileId(name: string): string {
  const bytes = createHash("md5").update(`OfflinePlayer:${name}`).digest();
  bytes[6] = (bytes[6]! & 0x0f) | 0x30;
  bytes[8] = (bytes[8]! & 0x3f) | 0x80;
  return bytes.toString("hex");
}

export function startMock(): Promise<MockServices> {
  const propertyKey = spki();
  const certificate = certificateAuthority();
  const joins: JoinRequest[] = [];
  const verifies: VerifyRequest[] = [];
  const server = createServer((request, response) => {
    handle(request, response, propertyKey, certificate, joins, verifies).catch((err: unknown) => {
      response.writeHead(500);
      response.end(err instanceof Error ? err.message : String(err));
    });
  });
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      const origin = `http://127.0.0.1:${port}`;
      resolve({
        origin,
        discoveryUrl: `${origin}/discovery`,
        joins,
        verifies,
        certificateKey: certificate.publicKey,
        close: () =>
          new Promise((done) => {
            server.close(() => done());
          }),
      });
    });
  });
}

interface CertificateBody {
  uuid: string;
  publicKey: string;
  /** 1 asks for 1.19's certificate. */
  format?: number;
}

async function handle(
  request: IncomingMessage,
  response: ServerResponse,
  propertyKey: string,
  certificate: { publicKey: string; privateKey: KeyObject },
  joins: JoinRequest[],
  verifies: VerifyRequest[],
): Promise<void> {
  const url = new URL(request.url ?? "/", "http://127.0.0.1");
  if (request.method === "GET" && url.pathname === "/discovery") {
    return json(response, 200, discovery(requestHost(request)));
  }
  // The second path is what authlib asks when given `/services` as its services host.
  if (request.method === "GET" && (url.pathname === "/publickeys" || url.pathname === "/services/publickeys")) {
    return json(response, 200, {
      profilePropertyKeys: [{ publicKey: propertyKey }],
      playerCertificateKeys: [{ publicKey: certificate.publicKey }],
    });
  }
  if (request.method === "POST" && url.pathname === "/player/certificate") {
    const body = JSON.parse(await readBody(request)) as CertificateBody;
    if (!/^[0-9a-f]{32}$/.test(body.uuid) || !body.publicKey) {
      response.writeHead(400);
      response.end();
      return;
    }
    const uuid = Buffer.from(body.uuid, "hex");
    const spki = Buffer.from(body.publicKey, "base64");
    const expiresAt = Date.now() + 24 * 60 * 60 * 1000;
    const payload = body.format === 1 ? legacyPayload(spki, expiresAt) : Buffer.alloc(24 + spki.length);
    if (body.format !== 1) {
      uuid.copy(payload, 0);
      payload.writeBigInt64BE(BigInt(expiresAt), 16);
      spki.copy(payload, 24);
    }
    const signature = sign("RSA-SHA1", payload, certificate.privateKey).toString("base64");
    return json(response, 200, { expiresAt, signature });
  }
  if (request.method === "POST" && url.pathname === "/session/join") {
    const body = JSON.parse(await readBody(request)) as JoinRequest;
    if (body.accessToken !== "mvmcc" || !body.serverId || !body.selectedProfile) {
      response.writeHead(403);
      response.end();
      return;
    }
    joins.push(body);
    response.writeHead(204);
    response.end();
    return;
  }
  // The second path is what authlib asks when given `/session` as its session host.
  const verifying = url.pathname === "/session/verify" || url.pathname === "/session/session/minecraft/hasJoined";
  if (request.method === "GET" && verifying) {
    const username = url.searchParams.get("username") ?? "";
    const serverId = url.searchParams.get("serverId") ?? "";
    const found = joins.some((join) => join.serverId === serverId && join.selectedProfile === profileId(username));
    verifies.push({ username, serverId, found });
    if (!found) {
      response.writeHead(204);
      response.end();
      return;
    }
    // Velocity builds its GameProfile from this reply, so it needs the name too.
    return json(response, 200, {
      id: profileId(username),
      name: username,
      properties: [],
      profileActions: [],
    });
  }
  if (request.method === "GET" && url.pathname.startsWith("/session/profile/")) {
    const id = url.pathname.slice("/session/profile/".length).replaceAll("-", "");
    // Only players who have been through verify are known.
    const known = verifies.find((row) => row.found && profileId(row.username) === id);
    if (!known) {
      response.writeHead(404);
      response.end();
      return;
    }
    return json(response, 200, {
      id,
      name: known.username,
      properties: [],
      profileActions: [],
    });
  }
  response.writeHead(404);
  response.end();
}

/** What 1.19 checks: the expiry in digits, then the key as PEM. */
export function legacyPayload(spki: Buffer, expiresAt: number): Buffer {
  const lines = spki.toString("base64").match(/.{1,76}/g)!.join("@NL@");
  const pem = `-----BEGIN RSA PUBLIC KEY-----@NL@${lines}@NL@-----END RSA PUBLIC KEY-----@NL@`;
  return Buffer.from(`${expiresAt}${pem}`.replaceAll("@NL@", String.fromCharCode(10)), "ascii");
}

function discovery(origin: string) {
  const endpoint = (uri: string) => ({ uri });
  return {
    environment: "mvmcc",
    product: "minecraft",
    discovery: {
      product: "minecraft",
      authentication: { endpoints: { getPublicKeys: endpoint(`${origin}/publickeys`) } },
      session: {
        endpoints: {
          join: endpoint(`${origin}/session/join`),
          verify: endpoint(`${origin}/session/verify`),
          getProfileById: endpoint(`${origin}/session/profile/{profileId}`),
        },
      },
      player: { endpoints: {} },
      profiles: { endpoints: {} },
      telemetry: { endpoints: {} },
    },
  };
}

function requestHost(request: IncomingMessage): string {
  const host = request.headers.host ?? "127.0.0.1";
  return `http://${host}`;
}

function certificateAuthority(): { publicKey: string; privateKey: KeyObject } {
  const { publicKey, privateKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
  return {
    publicKey: publicKey.export({ type: "spki", format: "der" }).toString("base64"),
    privateKey,
  };
}

function spki(): string {
  const { publicKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
  return publicKey.export({ type: "spki", format: "der" }).toString("base64");
}

function json(response: ServerResponse, status: number, body: unknown): void {
  const encoded = JSON.stringify(body);
  response.writeHead(status, { "content-type": "application/json" });
  response.end(encoded);
}

function readBody(request: IncomingMessage): Promise<string> {
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    request.on("data", (chunk: Buffer) => chunks.push(chunk));
    request.on("end", () => resolve(Buffer.concat(chunks).toString("utf8")));
    request.on("error", reject);
  });
}
