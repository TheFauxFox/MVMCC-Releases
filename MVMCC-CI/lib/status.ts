import { connect as connectTcp } from "node:net";

import { VANILLA } from "../servers/vanilla.ts";

/** Poll a status ping until the server returns `protocol`. RCON can be up before the first status connection is accepted. */
export function waitForStatus(port: number, timeoutMs = 20_000, protocol = VANILLA.protocol): Promise<void> {
  const started = Date.now();
  return new Promise((resolve, reject) => {
    const attempt = () => {
      if (Date.now() - started > timeoutMs) {
        reject(new Error(`status ping on ${port} was not ready`));
        return;
      }
      const host = "127.0.0.1";
      const hello = Buffer.concat([varint(protocol), mcString(host), ushort(port), varint(1)]);
      const socket = connectTcp(port, host, () => {
        socket.write(frame(0, hello));
        socket.write(frame(0, Buffer.alloc(0)));
      });
      let text = "";
      const timer = setTimeout(() => socket.destroy(), 1_000);
      const retry = () => {
        clearTimeout(timer);
        setTimeout(attempt, 200);
      };
      socket.on("data", (chunk: Buffer) => {
        text += chunk.toString("utf8");
      });
      socket.on("error", retry);
      socket.on("close", () => {
        clearTimeout(timer);
        if (text.includes(`"protocol":${protocol}`) || text.includes(`"protocol": ${protocol}`)) {
          resolve();
          return;
        }
        setTimeout(attempt, 200);
      });
    };
    attempt();
  });
}

function frame(id: number, body: Buffer): Buffer {
  const payload = Buffer.concat([varint(id), body]);
  return Buffer.concat([varint(payload.length), payload]);
}

function mcString(value: string): Buffer {
  const text = Buffer.from(value, "utf8");
  return Buffer.concat([varint(text.length), text]);
}

function ushort(value: number): Buffer {
  return Buffer.from([(value >> 8) & 0xff, value & 0xff]);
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
