import net from "node:net";

interface Packet {
  type: number;
  body: string;
}

export class Rcon {
  private buf = Buffer.alloc(0);
  private nextId = 1;
  private waiters = new Map<number, (packet: Packet) => void>();
  private authWait: ((packet: Packet) => void) | null = null;
  private readonly socket: net.Socket;

  constructor(socket: net.Socket) {
    this.socket = socket;
    socket.on("data", (chunk) => this.push(chunk));
  }

  static connect(port: number, password: string): Promise<Rcon> {
    return new Promise((resolve, reject) => {
      const socket = net.connect(port, "127.0.0.1");
      const rcon = new Rcon(socket);
      const fail = (err: Error) => {
        socket.destroy();
        reject(err);
      };
      socket.once("error", fail);
      socket.once("connect", () => {
        socket.off("error", fail);
        rcon
          .auth(password)
          .then(() => resolve(rcon))
          .catch(fail);
      });
    });
  }

  close(): void {
    this.socket.end();
  }

  command(body: string): Promise<string> {
    const id = this.nextId++;
    return this.roundTrip(id, 2, body, id);
  }

  private auth(password: string): Promise<void> {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("rcon auth timed out")), 10_000);
      this.authWait = (packet) => {
        clearTimeout(timer);
        this.authWait = null;
        if (packet.type !== 2) {
          reject(new Error(`rcon auth type ${packet.type}`));
          return;
        }
        resolve();
      };
      this.socket.write(encode(id, 3, password));
    });
  }

  private roundTrip(id: number, type: number, body: string, matchId: number): Promise<string> {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.waiters.delete(matchId);
        reject(new Error(`rcon timed out: ${body}`));
      }, 10_000);
      this.waiters.set(matchId, (packet) => {
        clearTimeout(timer);
        resolve(packet.body);
      });
      this.socket.write(encode(id, type, body));
    });
  }

  private push(chunk: Buffer): void {
    this.buf = Buffer.concat([this.buf, chunk]);
    while (this.buf.length >= 4) {
      const length = this.buf.readInt32LE(0);
      if (length < 10 || this.buf.length < 4 + length) {
        return;
      }
      const id = this.buf.readInt32LE(4);
      const type = this.buf.readInt32LE(8);
      const body = this.buf.subarray(12, 4 + length - 2).toString("utf8");
      this.buf = this.buf.subarray(4 + length);
      const packet = { type, body };
      if (type === 2 && this.authWait) {
        if (id === -1) {
          this.authWait = null;
          this.socket.destroy(new Error("rcon password rejected"));
          return;
        }
        this.authWait(packet);
        continue;
      }
      const waiter = this.waiters.get(id);
      if (waiter) {
        this.waiters.delete(id);
        waiter(packet);
      }
    }
  }
}

function encode(id: number, type: number, body: string): Buffer {
  const payload = Buffer.from(body, "utf8");
  const length = 4 + 4 + payload.length + 2;
  const packet = Buffer.alloc(4 + length);
  packet.writeInt32LE(length, 0);
  packet.writeInt32LE(id, 4);
  packet.writeInt32LE(type, 8);
  payload.copy(packet, 12);
  return packet;
}
