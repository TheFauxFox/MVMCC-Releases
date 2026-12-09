/**
 * Checks another player's signed chat the way a receiving client would, from a frame
 * capture: the profile key from `player_info_update` against the services' certificate
 * key, then each `player_chat` signature against that profile key. This is written
 * apart from Core on purpose, so Core's signing code is not checking itself.
 */
import { createHash, createPublicKey, verify, type KeyObject } from "node:crypto";
import { readdir, readFile } from "node:fs/promises";
import path from "node:path";

import { legacyPayload, profileId } from "../mock-services/server.ts";

export interface Witnessed {
  pass: boolean;
  certificate: boolean;
  messages: { content: string; index: number; verified: boolean; tamperRejected: boolean }[];
  error: string | null;
}

interface ChatSession {
  id: Buffer;
  expiresAt: bigint;
  publicKey: Buffer;
  signature: Buffer;
}

interface ChatMessage {
  sender: string;
  index: number;
  signature: Buffer | null;
  content: string;
  timestamp: bigint;
  salt: bigint;
  lastSeen: number;
}

class Reader {
  private at = 0;
  private readonly data: Buffer;
  constructor(data: Buffer) {
    this.data = data;
  }
  bytes(length: number): Buffer {
    if (length < 0 || this.at + length > this.data.length) {
      throw new Error(`read of ${length} past the end of a packet`);
    }
    this.at += length;
    return this.data.subarray(this.at - length, this.at);
  }
  u8(): number {
    return this.bytes(1)[0]!;
  }
  bool(): boolean {
    return this.u8() !== 0;
  }
  i64(): bigint {
    return this.bytes(8).readBigInt64BE();
  }
  varint(): number {
    let value = 0;
    for (let shift = 0; shift < 35; shift += 7) {
      const byte = this.u8();
      value |= (byte & 0x7f) << shift;
      if ((byte & 0x80) === 0) {
        return value;
      }
    }
    throw new Error("varint too long");
  }
  string(): string {
    return this.bytes(this.varint()).toString("utf8");
  }
}

/** The chat session `player_info_update` gives for `player`, if it carries one. */
function chatSession(body: Buffer, player: string): ChatSession | null {
  const r = new Reader(body);
  const actions = r.u8();
  let found: ChatSession | null = null;
  for (let left = r.varint(); left > 0; left--) {
    const id = r.bytes(16).toString("hex");
    if (actions & 1) {
      r.string();
      for (let properties = r.varint(); properties > 0; properties--) {
        r.string();
        r.string();
        if (r.bool()) r.string();
      }
    }
    if (actions & 2 && r.bool()) {
      const session = {
        id: r.bytes(16),
        expiresAt: r.i64(),
        publicKey: r.bytes(r.varint()),
        signature: r.bytes(r.varint()),
      };
      if (id === player) found = session;
    }
    if (actions & 4) r.varint();
    if (actions & 8) r.bool();
    if (actions & 16) r.varint();
    // A display name is an NBT component; vanilla sends none here.
    if (actions & 32 && r.bool()) throw new Error("player_info_update has a display name");
    if (actions & 64) r.varint();
    if (actions & 128) r.bool();
  }
  return found;
}

/** The signed parts at the front of `player_chat`. */
function chatMessage(body: Buffer, globalIndex: boolean): ChatMessage {
  const r = new Reader(body);
  if (globalIndex) r.varint();
  const sender = r.bytes(16).toString("hex");
  const index = r.varint();
  const signature = r.bool() ? r.bytes(256) : null;
  const content = r.string();
  const timestamp = r.i64();
  const salt = r.i64();
  const lastSeen = r.varint();
  return { sender, index, signature, content, timestamp, salt, lastSeen };
}

function int(value: number): Buffer {
  const out = Buffer.alloc(4);
  out.writeInt32BE(value);
  return out;
}

function long(value: bigint): Buffer {
  const out = Buffer.alloc(8);
  out.writeBigInt64BE(value);
  return out;
}

/** What a chat signature covers, for a message that acknowledges nothing. */
function signedBytes(message: ChatMessage, session: Buffer, index: number, content: string): Buffer {
  const text = Buffer.from(content, "utf8");
  return Buffer.concat([
    int(1),
    Buffer.from(message.sender, "hex"),
    session,
    int(index),
    long(message.salt),
    long(message.timestamp / 1000n),
    int(text.length),
    text,
    int(0), // last-seen signatures
  ]);
}

function verifyMessage(message: ChatMessage, key: KeyObject, session: Buffer): Witnessed["messages"][number] {
  const signature = message.signature;
  const check = (id: Buffer, index: number, content: string) =>
    signature !== null && verify("RSA-SHA256", signedBytes(message, id, index, content), key, signature);
  const otherSession = Buffer.from(session);
  otherSession[0] = otherSession[0]! ^ 0xff;
  return {
    content: message.content,
    index: message.index,
    // Mvmcc acknowledges nothing, so the server must report an empty last-seen list.
    verified: message.lastSeen === 0 && check(session, message.index, message.content),
    // The same signature must not fit different text, position or session.
    tamperRejected:
      !check(session, message.index, `${message.content}!`) &&
      !check(session, message.index + 1, message.content) &&
      !check(otherSession, message.index, message.content),
  };
}

/**
 * Reads the one capture in `dir` and verifies that `player`'s messages `expected`
 * arrived, in that order as the first links of one signed chain.
 */
export async function verifyWitnessed(
  dir: string,
  player: string,
  certificateKey: string,
  expected: string[],
  // 26.3 numbers `player_chat` packets in front; 1.19.3 to 1.20.1 don't.
  globalIndex = true,
): Promise<Witnessed> {
  const result: Witnessed = { pass: false, certificate: false, messages: [], error: null };
  try {
    const files = (await readdir(dir)).filter((file) => file.endsWith(".jsonl"));
    if (files.length !== 1) {
      throw new Error(`one capture file expected, found ${files.length}`);
    }
    const lines = (await readFile(path.join(dir, files[0]!), "utf8")).split("\n").filter(Boolean);
    const sender = profileId(player);
    let session: ChatSession | null = null;
    for (const line of lines.slice(1)) {
      const row = JSON.parse(line) as { dir: string; state: string; name: string; body?: string };
      if (row.dir !== "in" || row.state !== "play" || row.body === undefined) continue;
      if (row.name === "minecraft:player_info_update") {
        session = chatSession(Buffer.from(row.body, "hex"), sender) ?? session;
      } else if (row.name === "minecraft:player_chat") {
        const message = chatMessage(Buffer.from(row.body, "hex"), globalIndex);
        if (message.sender !== sender) continue;
        // A receiver can only use the session it has been told about by now.
        if (!session) throw new Error(`chat from ${player} before its chat session`);
        const certified = Buffer.concat([Buffer.from(sender, "hex"), long(session.expiresAt), session.publicKey]);
        const authority = createPublicKey({ key: Buffer.from(certificateKey, "base64"), format: "der", type: "spki" });
        result.certificate = verify("RSA-SHA1", certified, authority, session.signature);
        const key = createPublicKey({ key: session.publicKey, format: "der", type: "spki" });
        result.messages.push(verifyMessage(message, key, session.id));
      }
    }
    result.pass =
      result.certificate &&
      result.messages.length === expected.length &&
      result.messages.every(
        (message, i) => message.content === expected[i] && message.index === i && message.verified && message.tamperRejected,
      );
  } catch (err) {
    result.error = err instanceof Error ? err.message : String(err);
  }
  return result;
}

/** The key `player_info` gives for `player` when adding them, up to 1.19.2. */
function loginKey(body: Buffer, player: string): Omit<ChatSession, "id"> | null {
  const r = new Reader(body);
  if (r.varint() !== 0) return null;
  let found: Omit<ChatSession, "id"> | null = null;
  for (let left = r.varint(); left > 0; left--) {
    const id = r.bytes(16).toString("hex");
    r.string();
    for (let properties = r.varint(); properties > 0; properties--) {
      r.string();
      r.string();
      if (r.bool()) r.string();
    }
    r.varint();
    r.varint();
    if (r.bool()) r.string();
    if (r.bool()) {
      const key = { expiresAt: r.i64(), publicKey: r.bytes(r.varint()), signature: r.bytes(r.varint()) };
      if (id === player) found = key;
    }
  }
  return found;
}

interface OldMessage {
  sender: string;
  signature: Buffer;
  previous: Buffer | null;
  content: string;
  timestamp: bigint;
  salt: bigint;
  /** What the signature covers besides the above: the messages the sender had seen. */
  seen: Buffer[];
}

/** 1.19's `player_chat`, or with `chained` 1.19.1's. */
function oldMessage(body: Buffer, chained: boolean): OldMessage {
  const r = new Reader(body);
  const array = () => r.bytes(r.varint());
  if (!chained) {
    const content = (JSON.parse(r.string()) as { text: string }).text;
    if (r.bool()) r.string();
    r.varint();
    const sender = r.bytes(16).toString("hex");
    r.string();
    if (r.bool()) r.string();
    const timestamp = r.i64();
    const salt = r.i64();
    return { sender, signature: array(), previous: null, content, timestamp, salt, seen: [] };
  }
  const previous = r.bool() ? array() : null;
  const sender = r.bytes(16).toString("hex");
  const signature = array();
  const content = r.string();
  if (r.bool()) r.string();
  const timestamp = r.i64();
  const salt = r.i64();
  const seen: Buffer[] = [];
  for (let left = r.varint(); left > 0; left--) seen.push(Buffer.concat([Buffer.from([70]), r.bytes(16), array()]));
  return { sender, signature, previous, content, timestamp, salt, seen };
}

function oldSignedBytes(message: OldMessage, chained: boolean, content: string, previous: Buffer | null): Buffer {
  const sender = Buffer.from(message.sender, "hex");
  const seconds = long(message.timestamp / 1000n);
  if (!chained) {
    return Buffer.concat([long(message.salt), sender, seconds, Buffer.from(JSON.stringify({ text: content }))]);
  }
  const body = [long(message.salt), seconds, Buffer.from(content), Buffer.from([70]), ...message.seen];
  const hash = createHash("sha256").update(Buffer.concat(body)).digest();
  return Buffer.concat([previous ?? Buffer.alloc(0), sender, hash]);
}

/** The same as [`verifyWitnessed`] for 1.19 (759) and, with `chained`, 1.19.2 (760). */
export async function verifyWitnessed119(
  dir: string,
  player: string,
  certificateKey: string,
  expected: string[],
  chained: boolean,
): Promise<Witnessed> {
  const result: Witnessed = { pass: false, certificate: false, messages: [], error: null };
  try {
    const files = (await readdir(dir)).filter((file) => file.endsWith(".jsonl"));
    if (files.length !== 1) throw new Error(`one capture file expected, found ${files.length}`);
    const lines = (await readFile(path.join(dir, files[0]!), "utf8")).split("\n").filter(Boolean);
    const sender = profileId(player);
    let held: Omit<ChatSession, "id"> | null = null;
    let last: Buffer | null = null;
    for (const line of lines.slice(1)) {
      const row = JSON.parse(line) as { dir: string; state: string; name: string; body?: string };
      if (row.dir !== "in" || row.state !== "play" || row.body === undefined) continue;
      if (row.name === "minecraft:player_info") {
        held = loginKey(Buffer.from(row.body, "hex"), sender) ?? held;
      } else if (row.name === "minecraft:player_chat") {
        const message = oldMessage(Buffer.from(row.body, "hex"), chained);
        if (message.sender !== sender) continue;
        if (!held) throw new Error(`chat from ${player} before its key`);
        const certified = chained
          ? Buffer.concat([Buffer.from(sender, "hex"), long(held.expiresAt), held.publicKey])
          : legacyPayload(held.publicKey, Number(held.expiresAt));
        const authority = createPublicKey({ key: Buffer.from(certificateKey, "base64"), format: "der", type: "spki" });
        result.certificate = verify("RSA-SHA1", certified, authority, held.signature);
        const key = createPublicKey({ key: held.publicKey, format: "der", type: "spki" });
        const check = (content: string, previous: Buffer | null) =>
          verify("RSA-SHA256", oldSignedBytes(message, chained, content, previous), key, message.signature);
        // Each link names the one before it, from nothing at the start.
        const linked = !chained || (last === null ? message.previous === null : message.previous?.equals(last) === true);
        result.messages.push({
          content: message.content,
          index: result.messages.length,
          verified: linked && check(message.content, message.previous),
          tamperRejected:
            !check(`${message.content}!`, message.previous) && (!chained || !check(message.content, Buffer.alloc(256))),
        });
        last = message.signature;
      }
    }
    result.pass =
      result.certificate &&
      result.messages.length === expected.length &&
      result.messages.every((m, i) => m.content === expected[i] && m.verified && m.tamperRejected);
  } catch (err) {
    result.error = err instanceof Error ? err.message : String(err);
  }
  return result;
}
