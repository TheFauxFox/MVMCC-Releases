use std::fs;
use std::path::PathBuf;

use serde_json::Value;

const CAPABILITIES: &[(&str, &str)] = &[
    ("chat_signing", "ChatSigning"),
    ("profile_keys", "ProfileKeys"),
    ("signing_revision", "SigningRevision"),
    ("message_acks", "MessageAcks"),
    ("configuration_phase", "ConfigurationPhase"),
    ("chunk_batch_acks", "ChunkBatchAcks"),
    ("reconfiguration", "Reconfiguration"),
    ("nbt_text", "NbtText"),
    ("transfer", "Transfer"),
    ("cookies", "Cookies"),
];

const STATES: &[(&str, &str)] = &[
    ("handshake", "Handshake"),
    ("status", "Status"),
    ("login", "Login"),
    ("configuration", "Configuration"),
    ("play", "Play"),
];

fn main() {
    let data_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../protocol-data");
    println!("cargo:rerun-if-changed={}", data_root.display());

    let caps: Value = read_json(&data_root.join("capabilities.json"));
    let index: Value = read_json(&data_root.join("index.json"));

    let mut out = String::new();
    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\n");
    out.push_str("pub enum Capability {\n");
    for (_, variant) in CAPABILITIES {
        out.push_str("    ");
        out.push_str(variant);
        out.push_str(",\n");
    }
    out.push_str("}\n\n");
    out.push_str("pub const fn min_protocol(cap: Capability) -> i32 {\n    match cap {\n");
    let caps_obj = caps
        .as_object()
        .expect("capabilities.json must be an object");
    if caps_obj.len() != CAPABILITIES.len() {
        panic!(
            "capabilities.json has {} keys, expected {}",
            caps_obj.len(),
            CAPABILITIES.len()
        );
    }
    for (key, variant) in CAPABILITIES {
        let min = caps_obj
            .get(*key)
            .unwrap_or_else(|| panic!("capabilities.json missing {key}"))
            .as_i64()
            .unwrap_or_else(|| panic!("{key} must be an integer"));
        out.push_str(&format!("        Capability::{variant} => {min},\n"));
    }
    out.push_str("    }\n}\n\n");
    out.push_str(
        "pub const fn has(protocol: i32, cap: Capability) -> bool {\n    protocol >= min_protocol(cap)\n}\n\n",
    );
    out.push_str("pub const CAPABILITIES: &[(Capability, i32)] = &[\n");
    for (_, variant) in CAPABILITIES {
        out.push_str(&format!(
            "    (Capability::{variant}, min_protocol(Capability::{variant})),\n"
        ));
    }
    out.push_str("];\n\n");

    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\n");
    out.push_str("pub enum State {\n");
    for (_, variant) in STATES {
        out.push_str(&format!("    {variant},\n"));
    }
    out.push_str("}\n\n");
    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\n");
    out.push_str("pub enum Direction {\n    Clientbound,\n    Serverbound,\n}\n\n");

    out.push_str("#[derive(Clone, Copy, Debug)]\n");
    out.push_str("pub struct IdTable {\n");
    out.push_str("    pub by_id: &'static [&'static str],\n");
    out.push_str("    pub by_name: &'static [(&'static str, u16)],\n");
    out.push_str("}\n\n");
    out.push_str("impl IdTable {\n");
    out.push_str("    pub fn name(self, id: u32) -> Option<&'static str> {\n");
    out.push_str("        self.by_id.get(id as usize).copied().filter(|n| !n.is_empty())\n");
    out.push_str("    }\n\n");
    out.push_str("    pub fn id(self, name: &str) -> Option<u32> {\n");
    out.push_str("        self.by_name\n");
    out.push_str("            .binary_search_by_key(&name, |&(n, _)| n)\n");
    out.push_str("            .ok()\n");
    out.push_str("            .map(|i| u32::from(self.by_name[i].1))\n");
    out.push_str("    }\n}\n\n");

    out.push_str("#[derive(Clone, Copy, Debug)]\n");
    out.push_str("pub struct Protocol {\n");
    out.push_str("    pub id: i32,\n");
    out.push_str(
        "    /// For protocols whose crate takes its list from here: the first protocol it\n",
    );
    out.push_str("    /// speaks. 0 for crates that list their own.\n");
    out.push_str("    pub family: i32,\n");
    out.push_str("    pub versions: &'static [&'static str],\n");
    out.push_str("    pub java: u32,\n");
    out.push_str("    pub stable: bool,\n");
    out.push_str("    pub data_source: &'static str,\n");
    out.push_str("    pub server_jar_sha1: &'static str,\n");
    out.push_str("    /// The version's `en_us.json` (from the server jar), as JSON text.\n");
    out.push_str("    pub en_us: &'static str,\n");
    out.push_str(
        "    /// Other locales in the asset index: `(code, display name)`, sorted by code.\n",
    );
    out.push_str("    pub languages: &'static [(&'static str, &'static str)],\n");
    out.push_str(
        "    /// Command argument parsers (`minecraft:command_argument_type`) by protocol id.\n",
    );
    out.push_str("    pub argument_types: &'static [&'static str],\n");
    for (state_key, _) in STATES {
        for dir in ["clientbound", "serverbound"] {
            out.push_str(&format!("    pub {state_key}_{dir}: IdTable,\n"));
        }
    }
    out.push_str("}\n\n");
    out.push_str("impl Protocol {\n");
    out.push_str("    pub fn table(self, state: State, direction: Direction) -> IdTable {\n");
    out.push_str("        match (state, direction) {\n");
    for (state_key, state_var) in STATES {
        out.push_str(&format!(
            "            (State::{state_var}, Direction::Clientbound) => self.{state_key}_clientbound,\n"
        ));
        out.push_str(&format!(
            "            (State::{state_var}, Direction::Serverbound) => self.{state_key}_serverbound,\n"
        ));
    }
    out.push_str("        }\n    }\n}\n\n");

    let protocols = index["protocols"]
        .as_array()
        .expect("index.json protocols must be an array");
    let mut protocol_ids: Vec<i64> = Vec::new();
    for entry in protocols {
        let id = entry["protocol"]
            .as_i64()
            .expect("protocol must be an integer");
        protocol_ids.push(id);
        let dir = data_root.join(id.to_string());
        let packets: Value = read_json(&dir.join("packets.json"));
        let en_us = dir.join("en_us.json");
        if !en_us.is_file() {
            panic!("{} is missing (run datagen)", en_us.display());
        }
        // Versions without downloadable languages or a command tree leave these out.
        let optional = |file: &str, empty: Value| {
            let path = dir.join(file);
            if path.is_file() {
                read_json(&path)
            } else {
                empty
            }
        };
        let languages = optional("languages.json", Value::Object(Default::default()));
        let argument_types = optional("argument_types.json", Value::Array(Vec::new()));
        emit_protocol(
            &mut out,
            id,
            entry,
            &packets,
            &en_us,
            &languages,
            &argument_types,
        );
    }

    out.push_str("pub fn protocol(id: i32) -> Option<&'static Protocol> {\n    match id {\n");
    for id in &protocol_ids {
        out.push_str(&format!("        {id} => Some(&PROTOCOL_{id}),\n"));
    }
    out.push_str("        _ => None,\n    }\n}\n\n");
    let newest = protocol_ids
        .iter()
        .max()
        .expect("index.json lists no protocols");
    out.push_str(&format!("pub const NEWEST: i32 = {newest};\n\n"));
    out.push_str("pub const PROTOCOLS: &[i32] = &[\n");
    for id in &protocol_ids {
        out.push_str(&format!("    {id},\n"));
    }
    out.push_str("];\n");

    let dest = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("protocol_data.rs");
    fs::write(dest, out).unwrap();
}

fn emit_protocol(
    out: &mut String,
    id: i64,
    entry: &Value,
    packets: &Value,
    en_us: &std::path::Path,
    languages: &Value,
    argument_types: &Value,
) {
    for (state_key, _) in STATES {
        for dir in ["clientbound", "serverbound"] {
            let table = packets
                .get(*state_key)
                .and_then(|s| s.get(dir))
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default()));
            emit_table(out, &table_ident(id, state_key, dir), &table);
        }
    }

    let versions = entry["versions"]
        .as_array()
        .expect("versions must be an array");
    let java = entry["java"].as_u64().expect("java must be an integer");
    let stable = entry["stable"].as_bool().expect("stable must be a bool");
    let source = entry["data_source"]
        .as_str()
        .expect("data_source must be a string");
    let sha = entry["server_jar_sha1"]
        .as_str()
        .expect("server_jar_sha1 must be a string");

    out.push_str(&format!(
        "pub static PROTOCOL_{id}: Protocol = Protocol {{\n"
    ));
    out.push_str(&format!("    id: {id},\n"));
    let family = entry["family"].as_i64().unwrap_or(0);
    out.push_str(&format!("    family: {family},\n"));
    out.push_str("    versions: &[\n");
    for v in versions {
        let v = v.as_str().expect("version must be a string");
        out.push_str(&format!("        \"{}\",\n", escape(v)));
    }
    out.push_str("    ],\n");
    out.push_str(&format!("    java: {java},\n"));
    out.push_str(&format!("    stable: {stable},\n"));
    out.push_str(&format!("    data_source: \"{}\",\n", escape(source)));
    out.push_str(&format!("    server_jar_sha1: \"{}\",\n", escape(sha)));
    let en_us = en_us
        .canonicalize()
        .unwrap_or_else(|e| panic!("{}: {e}", en_us.display()));
    // `{:?}` writes a Rust string literal, escaping Windows backslashes.
    out.push_str(&format!(
        "    en_us: include_str!({:?}),\n",
        en_us.display().to_string()
    ));
    let languages = languages
        .as_object()
        .expect("languages.json must be an object");
    let mut codes: Vec<_> = languages.iter().collect();
    codes.sort_by(|a, b| a.0.cmp(b.0));
    out.push_str("    languages: &[\n");
    for (code, name) in codes {
        let name = name.as_str().expect("language name must be a string");
        out.push_str(&format!("        ({code:?}, {name:?}),\n"));
    }
    out.push_str("    ],\n");
    let argument_types = argument_types
        .as_array()
        .expect("argument_types.json must be an array");
    out.push_str("    argument_types: &[\n");
    for name in argument_types {
        let name = name.as_str().expect("argument type must be a string");
        out.push_str(&format!("        {name:?},\n"));
    }
    out.push_str("    ],\n");
    for (state_key, _) in STATES {
        for dir in ["clientbound", "serverbound"] {
            let ident = table_ident(id, state_key, dir);
            out.push_str(&format!("    {state_key}_{dir}: {ident},\n"));
        }
    }
    out.push_str("};\n\n");
}

fn table_ident(id: i64, state: &str, dir: &str) -> String {
    format!("T_{id}_{state}_{dir}").to_ascii_uppercase()
}

fn emit_table(out: &mut String, name: &str, table: &Value) {
    let obj = table.as_object().unwrap_or_else(|| {
        panic!("{name} packet table is not an object");
    });
    let mut pairs: Vec<(u16, String)> = Vec::with_capacity(obj.len());
    for (packet_name, body) in obj {
        let id = body["protocol_id"]
            .as_u64()
            .unwrap_or_else(|| panic!("{packet_name} missing protocol_id"));
        if id > u16::MAX as u64 {
            panic!("{packet_name} id {id} does not fit in u16");
        }
        pairs.push((id as u16, packet_name.clone()));
    }
    let max = pairs.iter().map(|(id, _)| *id).max().unwrap_or(0);
    let mut by_id = vec![
        String::new();
        if pairs.is_empty() {
            0
        } else {
            max as usize + 1
        }
    ];
    for (id, packet_name) in &pairs {
        let slot = &mut by_id[*id as usize];
        if !slot.is_empty() {
            panic!("duplicate protocol id {id} in {name}");
        }
        *slot = packet_name.clone();
    }
    pairs.sort_by(|a, b| a.1.cmp(&b.1));

    out.push_str(&format!("static {name}_BY_ID: &[&str] = &[\n"));
    for packet_name in &by_id {
        out.push_str(&format!("    \"{}\",\n", escape(packet_name)));
    }
    out.push_str("];\n");
    out.push_str(&format!("static {name}_BY_NAME: &[(&str, u16)] = &[\n"));
    for (id, packet_name) in &pairs {
        out.push_str(&format!("    (\"{}\", {id}),\n", escape(packet_name)));
    }
    out.push_str("];\n");
    out.push_str(&format!(
        "const {name}: IdTable = IdTable {{ by_id: {name}_BY_ID, by_name: {name}_BY_NAME }};\n\n"
    ));
}

fn read_json(path: &std::path::Path) -> Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}
