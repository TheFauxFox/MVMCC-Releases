import { readFileSync } from "node:fs";
import { createServer, type Server, type Socket } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { VANILLA } from "../servers/vanilla.ts";

type Tables = Record<string, Record<string, Record<string, { protocol_id: number }>>>;

const core = process.env.MVMCC_CORE ?? path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..", "MVMCC-Core");
const tables = JSON.parse(
  readFileSync(path.join(core, "protocol-data", String(VANILLA.protocol), "packets.json"), "utf8"),
) as Tables;

/** A packet's number in the release under test. */
function id(state: string, direction: "clientbound" | "serverbound", name: string): number {
  const entry = tables[state]?.[direction]?.[`minecraft:${name}`];
  if (!entry) {
    throw new Error(`no ${state} ${direction} ${name} in protocol ${VANILLA.protocol}`);
  }
  return entry.protocol_id;
}

export interface CookieReply {
  where: string;
  key: string;
  payload: string | null;
}

export interface TransferMock {
  port: number;
  replies: CookieReply[];
  close(): Promise<void>;
}

const KEY = "mvmcc:hop";
const PAYLOAD = Buffer.from("hop-ok");
/** A profile with no properties, then 26.x's session id and options (none). */
const LOGIN_FINISHED = Buffer.concat([Buffer.alloc(16), string("Mvmcc"), Buffer.alloc(1 + 16 + 1)]);

export function startTransfer(): Promise<TransferMock> {
  const replies: CookieReply[] = [];
  let origin: Server;
  let next: Server;
  const sockets = new Set<Socket>();
  return new Promise((resolve, reject) => {
    next = createServer((socket) => {
      sockets.add(socket);
      serveNext(socket, replies).catch((err: unknown) => {
        socket.destroy();
        console.error(err);
      });
    });
    next.once("error", reject);
    next.listen(0, "127.0.0.1", () => {
      const nextPort = listenPort(next);
      origin = createServer((socket) => {
        sockets.add(socket);
        serveOrigin(socket, nextPort, replies).catch((err: unknown) => {
          socket.destroy();
          console.error(err);
        });
      });
      origin.once("error", reject);
      origin.listen(0, "127.0.0.1", () => {
        resolve({
          port: listenPort(origin),
          replies,
          close: () =>
            new Promise((done) => {
              for (const socket of sockets) {
                socket.destroy();
              }
              origin.close(() => next.close(() => done()));
            }),
        });
      });
    });
  });
}

async function serveOrigin(socket: Socket, nextPort: number, replies: CookieReply[]): Promise<void> {
  const reader = new FrameReader(socket);
  const handshake = await reader.next();
  await reader.next();
  // Core asks the version before joining; a handshake ending in 1 is that status ping.
  if (handshake.body[handshake.body.length - 1] === 1) {
    const status = { version: { name: VANILLA.version, protocol: VANILLA.protocol } };
    socket.write(frame(0, string(JSON.stringify(status))));
    // The ping that follows is echoed, or Core counts the whole query as failed.
    const ping = await reader.next();
    socket.end(frame(1, ping.body));
    return;
  }
  socket.write(frame(id("login", "clientbound", "cookie_request"), string(KEY)));
  replies.push({ where: "origin-login", ...(await cookie(reader, id("login", "serverbound", "cookie_response"))) });
  socket.write(frame(id("login", "clientbound", "login_finished"), LOGIN_FINISHED));
  await reader.next();
  await reader.next();
  await reader.next();
  socket.write(frame(id("configuration", "clientbound", "store_cookie"), Buffer.concat([string(KEY), bytes(PAYLOAD)])));
  socket.write(frame(id("configuration", "clientbound", "cookie_request"), string(KEY)));
  replies.push({ where: "origin-config", ...(await cookie(reader, id("configuration", "serverbound", "cookie_response"))) });
  // The last byte is 26.4's empty property map.
  const target = Buffer.concat([string("127.0.0.1"), varint(nextPort), varint(0)]);
  socket.write(frame(id("configuration", "clientbound", "transfer"), target));
  socket.end();
}

async function serveNext(socket: Socket, replies: CookieReply[]): Promise<void> {
  const reader = new FrameReader(socket);
  await reader.next();
  await reader.next();
  socket.write(frame(id("login", "clientbound", "cookie_request"), string(KEY)));
  replies.push({ where: "next-login", ...(await cookie(reader, id("login", "serverbound", "cookie_response"))) });
  socket.write(frame(id("login", "clientbound", "login_finished"), LOGIN_FINISHED));
  await reader.next();
  await reader.next();
  await reader.next();
  socket.write(frame(id("configuration", "clientbound", "finish_configuration"), Buffer.alloc(0)));
  // A real server's first play packet is what moves the client into play. The client
  // sends player_loaded only after it sees one, so send a keep_alive to stand in for it.
  socket.write(keepAlive());
  for (;;) {
    const packet = await reader.next();
    if (packet.id === id("play", "serverbound", "player_loaded")) {
      break;
    }
  }
  socket.write(frame(id("play", "clientbound", "start_configuration"), Buffer.alloc(0)));
  for (;;) {
    const packet = await reader.next();
    if (packet.id === id("play", "serverbound", "configuration_acknowledged")) {
      break;
    }
  }
  socket.write(frame(id("configuration", "clientbound", "cookie_request"), string(KEY)));
  replies.push({ where: "next-reconfigure", ...(await cookie(reader, id("configuration", "serverbound", "cookie_response"))) });
  socket.write(frame(id("configuration", "clientbound", "finish_configuration"), Buffer.alloc(0)));
  // Back to play after re-configuration: the client needs a play packet again.
  socket.write(keepAlive());
}

function keepAlive(): Buffer {
  const token = Buffer.alloc(8);
  token.writeBigInt64BE(BigInt(Date.now()));
  return frame(id("play", "clientbound", "keep_alive"), token);
}

class FrameReader {
  private pending: Buffer<ArrayBufferLike> = Buffer.alloc(0);
  private readonly socket: Socket;

  constructor(socket: Socket) {
    this.socket = socket;
  }

  next(): Promise<{ id: number; body: Buffer }> {
    return new Promise((resolve, reject) => {
      const tryRead = () => {
        const parsed = takeFrame(this.pending);
        if (parsed) {
          this.pending = parsed.rest;
          resolve(parsed.packet);
          return true;
        }
        return false;
      };
      if (tryRead()) {
        return;
      }
      const timer = setTimeout(() => {
        cleanup();
        reject(new Error("transfer mock timed out"));
      }, 8_000);
      const onData = (chunk: Buffer) => {
        this.pending = Buffer.concat([this.pending, chunk]);
        if (tryRead()) {
          cleanup();
        }
      };
      const onError = (err: Error) => {
        cleanup();
        reject(err);
      };
      const cleanup = () => {
        clearTimeout(timer);
        this.socket.off("data", onData);
        this.socket.off("error", onError);
      };
      this.socket.on("data", onData);
      this.socket.on("error", onError);
    });
  }
}

function takeFrame(buffer: Buffer): { packet: { id: number; body: Buffer }; rest: Buffer } | null {
  const length = readVarint(buffer, 0);
  if (!length || buffer.length < length.next + length.value) {
    return null;
  }
  const payload = buffer.subarray(length.next, length.next + length.value);
  const id = readVarint(payload, 0);
  if (!id) {
    return null;
  }
  return {
    packet: { id: id.value, body: Buffer.from(payload.subarray(id.next)) },
    rest: Buffer.from(buffer.subarray(length.next + length.value)),
  };
}

async function cookie(
  reader: FrameReader,
  packetId: number,
): Promise<{ key: string; payload: string | null }> {
  let packet = await reader.next();
  while (packet.id !== packetId) {
    packet = await reader.next();
  }
  let offset = 0;
  const key = readString(packet.body, offset);
  offset = key.next;
  const present = packet.body[offset] === 1;
  offset += 1;
  if (!present) {
    return { key: key.value, payload: null };
  }
  const length = readVarint(packet.body, offset);
  if (!length) {
    throw new Error("cookie payload length missing");
  }
  const start = length.next;
  const payload = packet.body.subarray(start, start + length.value).toString("utf8");
  return { key: key.value, payload };
}

function listenPort(server: Server): number {
  const address = server.address();
  return typeof address === "object" && address ? address.port : 0;
}

function frame(id: number, body: Buffer): Buffer {
  const payload = Buffer.concat([varint(id), body]);
  return Buffer.concat([varint(payload.length), payload]);
}

function string(value: string): Buffer {
  const text = Buffer.from(value, "utf8");
  return Buffer.concat([varint(text.length), text]);
}

function bytes(value: Buffer): Buffer {
  return Buffer.concat([varint(value.length), value]);
}

function varint(value: number): Buffer {
  const out: number[] = [];
  let rest = value >>> 0;
  while (rest > 0x7f) {
    out.push((rest & 0x7f) | 0x80);
    rest >>>= 7;
  }
  out.push(rest);
  return Buffer.from(out);
}

function readVarint(buffer: Buffer, offset: number): { value: number; next: number } | null {
  let value = 0;
  let shift = 0;
  let cursor = offset;
  while (cursor < buffer.length && shift < 35) {
    const byte = buffer[cursor];
    value |= (byte & 0x7f) << shift;
    cursor += 1;
    if ((byte & 0x80) === 0) {
      return { value, next: cursor };
    }
    shift += 7;
  }
  return null;
}

function readString(buffer: Buffer, offset: number): { value: string; next: number } {
  const length = readVarint(buffer, offset);
  if (!length) {
    throw new Error("string length missing");
  }
  const end = length.next + length.value;
  return { value: buffer.subarray(length.next, end).toString("utf8"), next: end };
}
