// Signs a release exe with the owner's ed25519 key (Node 22+, no packages).
//
//   node scripts/sign.mjs keygen <key.pem>   makes the key; prints the public key to paste into src/update.rs
//   node scripts/sign.mjs sign <key.pem> <file>   writes <file>.sig (128 hex digits)
import { generateKeyPairSync, createPrivateKey, createPublicKey, sign } from "node:crypto";
import { readFileSync, writeFileSync, existsSync } from "node:fs";

const [mode, keyPath, file] = process.argv.slice(2);
const bytes = (key) => [...key.export({ format: "der", type: "spki" }).subarray(-32)];

if (mode === "keygen" && keyPath) {
  if (existsSync(keyPath)) throw new Error(`${keyPath} exists; not overwriting it`);
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  writeFileSync(keyPath, privateKey.export({ format: "pem", type: "pkcs8" }), { mode: 0o600 });
  console.log(`const PUBLIC_KEY: [u8; 32] = [${bytes(publicKey).join(", ")}];`);
} else if (mode === "sign" && keyPath && file) {
  const key = createPrivateKey(readFileSync(keyPath));
  const signature = sign(null, readFileSync(file), key);
  writeFileSync(`${file}.sig`, signature.toString("hex"));
  console.log(`${file}.sig  public key ${bytes(createPublicKey(key)).join(", ")}`);
} else {
  throw new Error("usage: sign.mjs keygen <key.pem> | sign <key.pem> <file>");
}
