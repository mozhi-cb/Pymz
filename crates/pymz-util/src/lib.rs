//! Shared utilities for the Pymz native build engine.
//!
//! Pure standard library: SHA-256 (matching FIPS 180-2 vectors), hex,
//! deterministic JSON (writer byte-compatible with the Python
//! implementation's `json.dumps(indent=2, sort_keys=True)`), a JSON
//! parser for reading manifests/PyPI responses, atomic file writes, and
//! the shared error type.
//!
//! The crate is intentionally dependency-free: the build environment
//! cannot reach crates.io, so everything here is implemented in-tree
//! and unit-tested.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

/// Version of the Pymz engine (kept identical to the Python reference
/// implementation so cache keys and manifests stay compatible).
pub const VERSION: &str = "0.2.0";

/// Shared error type: a human-readable message, printed by the CLI as
/// `pymz: error: <message>` with exit code 2.
#[derive(Debug, Clone)]
pub struct PymzError {
    pub message: String,
}

impl PymzError {
    pub fn new(message: impl Into<String>) -> Self {
        PymzError {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for PymzError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for PymzError {}

impl From<std::io::Error> for PymzError {
    fn from(error: std::io::Error) -> Self {
        PymzError::new(format!("I/O error: {error}"))
    }
}

pub type Result<T> = std::result::Result<T, PymzError>;

// ----------------------------------------------------------------- sha256

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1,
    0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
    0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
    0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
    0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Streaming SHA-256 (same algorithm as the C++ core; results are
/// cross-checked in tests).
pub struct Sha256 {
    state: [u32; 8],
    total_bytes: u64,
    buffer: [u8; 64],
    buffer_len: usize,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Sha256 {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                0x1f83d9ab, 0x5be0cd19,
            ],
            total_bytes: 0,
            buffer: [0u8; 64],
            buffer_len: 0,
        }
    }

    fn compress(&mut self, chunk: &[u8]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let take = std::cmp::min(data.len(), 64 - self.buffer_len);
            self.buffer[self.buffer_len..self.buffer_len + take]
                .copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];
            if self.buffer_len == 64 {
                let buffer = self.buffer;
                self.compress(&buffer);
                self.buffer_len = 0;
            }
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let bits = self.total_bytes.wrapping_mul(8);
        let mut pad = [0x80u8];
        self.update(&mut pad);
        pad = [0u8];
        while self.buffer_len != 56 {
            self.update(&mut pad);
        }
        let length_be = bits.to_be_bytes();
        self.update(&length_be);
        let mut digest = [0u8; 32];
        for i in 0..8 {
            digest[4 * i..4 * i + 4].copy_from_slice(&self.state[i].to_be_bytes());
        }
        digest
    }
}

pub fn hex(digest: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// SHA-256 of a byte slice, lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex(&hasher.finish())
}

/// SHA-256 of a file, lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String> {
    let data = fs::read(path)
        .map_err(|error| PymzError::new(format!("cannot read {}: {error}", path.display())))?;
    Ok(sha256_hex(&data))
}

// ------------------------------------------------------------------ files

/// Write a file atomically: temp file in the same directory, then
/// rename. Concurrent writers never leave a partial artifact behind.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(directory)?;
    let tmp: PathBuf = directory.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string()),
        std::process::id()
    ));
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all().map_err(|error| PymzError::new(format!("{error}")))?;
    }
    fs::rename(&tmp, path).map_err(|error| {
        let _ = fs::remove_file(&tmp);
        PymzError::new(format!(
            "cannot rename {} -> {}: {error}",
            tmp.display(),
            path.display()
        ))
    })?;
    Ok(())
}

// ------------------------------------------------------------------- json

/// Minimal JSON value (order-preserving object representation).
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(entries) => entries.iter().find(|(name, _)| name == key).map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Json::Int(value) => Some(*value),
            Json::Float(value) => Some(*value as i64),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Float(value) => Some(*value),
            Json::Int(value) => Some(*value as f64),
            _ => None,
        }
    }

    pub fn as_arr(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(items) => Some(items),
            _ => None,
        }
    }

    /// Iterate object entries in stored order.
    pub fn entries(&self) -> &[(String, Json)] {
        match self {
            Json::Obj(entries) => entries,
            _ => &[],
        }
    }

    pub fn str_field(&self, key: &str) -> String {
        self.get(key).and_then(Json::as_str).unwrap_or("").to_string()
    }

    pub fn obj_entry(&self, key: &str) -> Option<Json> {
        self.get(key).cloned()
    }
}

/// Escape a string the way Python's `json.dumps(ensure_ascii=True)`
/// does, so serialized manifests are byte-identical.
pub fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

fn write_scalar(value: &Json, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Int(number) => out.push_str(&number.to_string()),
        Json::Float(number) => out.push_str(&format_json_float(*number)),
        Json::Str(text) => {
            out.push('"');
            out.push_str(&json_escape(text));
            out.push('"');
        }
        _ => {}
    }
}

fn format_json_float(value: f64) -> String {
    if value == value.trunc() && value.abs() < 1e15 {
        format!("{:.1}", value)
    } else {
        format!("{}", value)
    }
}

fn write_indent(value: &Json, depth: usize, sort_keys: bool, out: &mut String) {
    let indent = "  ".repeat(depth);
    let inner = "  ".repeat(depth + 1);
    match value {
        Json::Obj(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            let mut items: Vec<(&String, &Json)> = entries.iter().map(|(k, v)| (k, v)).collect();
            if sort_keys {
                items.sort_by(|a, b| a.0.cmp(b.0));
            }
            out.push_str("{\n");
            for (index, (key, value)) in items.iter().enumerate() {
                out.push_str(&inner);
                out.push('"');
                out.push_str(&json_escape(key));
                out.push_str("\": ");
                write_indent(value, depth + 1, sort_keys, out);
                if index + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&indent);
            out.push('}');
        }
        Json::Arr(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                out.push_str(&inner);
                write_indent(item, depth + 1, sort_keys, out);
                if index + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&indent);
            out.push(']');
        }
        scalar => write_scalar(scalar, out),
    }
}

/// Serialize like Python `json.dumps(value, indent=2, sort_keys=True)`
/// (plus a trailing newline where the Python writer adds one).
pub fn json_dumps_sorted(value: &Json) -> String {
    let mut out = String::new();
    write_indent(value, 0, true, &mut out);
    out
}

pub fn json_dumps_unsorted(value: &Json) -> String {
    let mut out = String::new();
    write_indent(value, 0, false, &mut out);
    out
}

// ------------------------------------------------------------ json parser

struct JsonParser<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_whitespace(&mut self) {
        while self.position < self.bytes.len() {
            let byte = self.bytes[self.position];
            if byte == b' ' || byte == b'\t' || byte == b'\n' || byte == b'\r' {
                self.position += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn expect(&mut self, byte: u8) -> Result<()> {
        if self.peek() == Some(byte) {
            self.position += 1;
            Ok(())
        } else {
            Err(PymzError::new(format!(
                "JSON: expected '{}' at byte {}",
                byte as char, self.position
            )))
        }
    }

    fn parse_value(&mut self) -> Result<Json> {
        self.skip_whitespace();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => Ok(Json::Str(self.parse_string()?)),
            Some(b't') => self.parse_literal("true", Json::Bool(true)),
            Some(b'f') => self.parse_literal("false", Json::Bool(false)),
            Some(b'n') => self.parse_literal("null", Json::Null),
            Some(byte) if byte == b'-' || byte.is_ascii_digit() => self.parse_number(),
            other => Err(PymzError::new(format!(
                "JSON: unexpected {:?} at byte {}",
                other.map(|b| b as char),
                self.position
            ))),
        }
    }

    fn parse_literal(&mut self, text: &str, value: Json) -> Result<Json> {
        if self.bytes[self.position..].starts_with(text.as_bytes()) {
            self.position += text.len();
            Ok(value)
        } else {
            Err(PymzError::new("JSON: bad literal".to_string()))
        }
    }

    fn parse_object(&mut self) -> Result<Json> {
        self.expect(b'{')?;
        let mut entries = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.position += 1;
            return Ok(Json::Obj(entries));
        }
        loop {
            self.skip_whitespace();
            let key = self.parse_string()?;
            self.skip_whitespace();
            self.expect(b':')?;
            let value = self.parse_value()?;
            entries.push((key, value));
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.position += 1;
                }
                Some(b'}') => {
                    self.position += 1;
                    return Ok(Json::Obj(entries));
                }
                _ => {
                    return Err(PymzError::new(format!(
                        "JSON: expected ',' or '}}' at byte {}",
                        self.position
                    )))
                }
            }
        }
    }

    fn parse_array(&mut self) -> Result<Json> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.position += 1;
            return Ok(Json::Arr(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.position += 1;
                }
                Some(b']') => {
                    self.position += 1;
                    return Ok(Json::Arr(items));
                }
                _ => {
                    return Err(PymzError::new(format!(
                        "JSON: expected ',' or ']' at byte {}",
                        self.position
                    )))
                }
            }
        }
    }

    fn parse_string(&mut self) -> Result<String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let byte = self
                .peek()
                .ok_or_else(|| PymzError::new("JSON: unterminated string".to_string()))?;
            self.position += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escape = self
                        .peek()
                        .ok_or_else(|| PymzError::new("JSON: unterminated escape".to_string()))?;
                    self.position += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b't' => out.push('\t'),
                        b'r' => out.push('\r'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..0xDC00).contains(&code) {
                                // surrogate pair
                                if self.bytes[self.position..].starts_with(b"\\u") {
                                    self.position += 2;
                                    let low = self.parse_hex4()?;
                                    if (0xDC00..0xE000).contains(&low) {
                                        let combined =
                                            0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                        if let Some(character) = char::from_u32(combined) {
                                            out.push(character);
                                        }
                                    } else {
                                        out.push('\u{fffd}');
                                    }
                                } else {
                                    out.push('\u{fffd}');
                                }
                            } else if let Some(character) = char::from_u32(code) {
                                out.push(character);
                            } else {
                                out.push('\u{fffd}');
                            }
                        }
                        other => {
                            return Err(PymzError::new(format!(
                                "JSON: bad escape '\\{}'",
                                other as char
                            )))
                        }
                    }
                }
                byte if byte < 0x20 => {
                    return Err(PymzError::new("JSON: control character in string".to_string()))
                }
                byte => {
                    // Re-decode UTF-8 sequences.
                    let start = self.position - 1;
                    let width = utf8_width(byte);
                    let end = start + width;
                    if end > self.bytes.len() {
                        return Err(PymzError::new("JSON: truncated UTF-8".to_string()));
                    }
                    let text = std::str::from_utf8(&self.bytes[start..end])
                        .map_err(|_| PymzError::new("JSON: invalid UTF-8".to_string()))?;
                    out.push_str(text);
                    self.position = end;
                }
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u32> {
        if self.position + 4 > self.bytes.len() {
            return Err(PymzError::new("JSON: truncated \\u escape".to_string()));
        }
        let text = std::str::from_utf8(&self.bytes[self.position..self.position + 4])
            .map_err(|_| PymzError::new("JSON: bad \\u escape".to_string()))?;
        let code = u32::from_str_radix(text, 16)
            .map_err(|_| PymzError::new("JSON: bad \\u escape".to_string()))?;
        self.position += 4;
        Ok(code)
    }

    fn parse_number(&mut self) -> Result<Json> {
        let start = self.position;
        if self.peek() == Some(b'-') {
            self.position += 1;
        }
        let mut is_float = false;
        while let Some(byte) = self.peek() {
            if byte.is_ascii_digit() {
                self.position += 1;
            } else if byte == b'.' || byte == b'e' || byte == b'E' || byte == b'+' || byte == b'-' {
                is_float = true;
                self.position += 1;
            } else {
                break;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.position])
            .map_err(|_| PymzError::new("JSON: bad number".to_string()))?;
        if !is_float {
            if let Ok(value) = text.parse::<i64>() {
                return Ok(Json::Int(value));
            }
        }
        text.parse::<f64>()
            .map(Json::Float)
            .map_err(|_| PymzError::new(format!("JSON: bad number {text:?}")))
    }
}

fn utf8_width(byte: u8) -> usize {
    if byte < 0x80 {
        1
    } else if byte >> 5 == 0b110 {
        2
    } else if byte >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

/// Parse a JSON document.
pub fn json_parse(text: &str) -> Result<Json> {
    let mut parser = JsonParser {
        bytes: text.as_bytes(),
        position: 0,
    };
    let value = parser.parse_value()?;
    parser.skip_whitespace();
    if parser.position != parser.bytes.len() {
        return Err(PymzError::new("JSON: trailing content".to_string()));
    }
    Ok(value)
}

/// Parse a JSON document from bytes.
pub fn json_parse_bytes(bytes: &[u8]) -> Result<Json> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| PymzError::new("JSON: invalid UTF-8 document".to_string()))?;
    json_parse(text)
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_reference_vectors() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let million = vec![b'a'; 1_000_000];
        assert_eq!(
            sha256_hex(&million),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn sha256_streaming_matches_bulk() {
        let data: Vec<u8> = (0u8..=255).cycle().take(100_003).collect();
        let mut hasher = Sha256::new();
        for chunk in data.chunks(17) {
            hasher.update(chunk);
        }
        assert_eq!(hex(&hasher.finish()), sha256_hex(&data));
    }

    #[test]
    fn json_roundtrip() {
        let text = r#"{"name":"x","n":3,"f":1.5,"arr":[1,2,{"k":"v"}],"nested":{"a":true}}"#;
        let value = json_parse(text).unwrap();
        assert_eq!(value.str_field("name"), "x");
        assert_eq!(value.get("n").and_then(Json::as_i64), Some(3));
    }

    #[test]
    fn json_dumps_matches_python_layout() {
        // Byte-identical to json.dumps({"a": [1, 2], "b": "x"}, indent=2, sort_keys=True)
        let value = Json::Obj(vec![
            ("b".to_string(), Json::Str("x".to_string())),
            ("a".to_string(), Json::Arr(vec![Json::Int(1), Json::Int(2)])),
        ]);
        assert_eq!(
            json_dumps_sorted(&value),
            "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": \"x\"\n}"
        );
    }

    #[test]
    fn json_escape_matches_python() {
        assert_eq!(json_escape("a\nb\"c\\d"), "a\\nb\\\"c\\\\d");
        assert_eq!(json_escape("\u{7}\u{b}é"), "\\u0007\\u000b\\u00e9");
    }

    #[test]
    fn json_empty_containers() {
        assert_eq!(json_dumps_sorted(&Json::Obj(vec![])), "{}");
        assert_eq!(json_dumps_sorted(&Json::Arr(vec![])), "[]");
    }

    #[test]
    fn atomic_write_replaces_content() {
        let directory = std::env::temp_dir().join("pymz-util-test-atomic");
        let _ = std::fs::remove_dir_all(&directory);
        let path = directory.join("nested").join("file.txt");
        atomic_write(&path, b"one").unwrap();
        atomic_write(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        let _ = std::fs::remove_dir_all(&directory);
    }
}
