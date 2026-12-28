//! Steam's binary KeyValues format, as used by `shortcuts.vdf`.
//!
//! Layout: a sequence of `<type byte> <key>\0 <value>` records ending in
//! `0x08`. Maps nest the same layout. Order is kept ([`Map`] is a Vec, not a
//! HashMap) so that loading and saving an untouched file reproduces it byte
//! for byte; the test suite checks that against a real file when one exists.
//!
//! Keys are case-insensitive to Steam, and different Steam versions spell
//! them differently (`AppName` vs `appname`), so lookups go through
//! [`Map::get`] / [`Map::set`], which match case-insensitively and keep
//! whatever spelling is already there.

use anyhow::{Result, bail};

const T_MAP: u8 = 0;
const T_STR: u8 = 1;
const T_INT: u8 = 2;
const T_FLOAT: u8 = 3;
const T_PTR: u8 = 4;
const T_COLOR: u8 = 6;
const T_U64: u8 = 7;
const T_END: u8 = 8;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Map(Map),
    Str(String),
    Int(i32),
    Float(f32),
    Ptr(i32),
    Color(i32),
    U64(u64),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        if let Value::Str(s) = self { Some(s) } else { None }
    }
    pub fn as_int(&self) -> Option<i32> {
        match self {
            Value::Int(n) | Value::Ptr(n) | Value::Color(n) => Some(*n),
            _ => None,
        }
    }
    pub fn as_map(&self) -> Option<&Map> {
        if let Value::Map(m) = self { Some(m) } else { None }
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::Str(s.to_string())
    }
}
impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::Str(s)
    }
}
impl From<i32> for Value {
    fn from(n: i32) -> Self {
        Value::Int(n)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Map(pub Vec<(String, Value)>);

impl Map {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
    }
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        self.0.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
    }
    pub fn str(&self, key: &str) -> &str {
        self.get(key).and_then(Value::as_str).unwrap_or("")
    }
    /// Replace the value under whatever spelling of `key` exists, or append.
    pub fn set(&mut self, key: &str, value: impl Into<Value>) {
        let value = value.into();
        match self.get_mut(key) {
            Some(v) => *v = value,
            None => self.0.push((key.to_string(), value)),
        }
    }
    pub fn values(&self) -> impl Iterator<Item = &Value> {
        self.0.iter().map(|(_, v)| v)
    }
}

pub fn parse(buf: &[u8]) -> Result<Map> {
    let mut i = 0;
    let map = parse_map(buf, &mut i)?;
    Ok(map)
}

fn cstr(buf: &[u8], i: &mut usize) -> Result<String> {
    let Some(len) = buf[*i..].iter().position(|&b| b == 0) else { bail!("unterminated string at offset {i}") };
    let s = std::str::from_utf8(&buf[*i..*i + len])
        .map_err(|_| anyhow::anyhow!("string at offset {i} isn't UTF-8"))?
        .to_string();
    *i += len + 1;
    Ok(s)
}

fn take<const N: usize>(buf: &[u8], i: &mut usize) -> Result<[u8; N]> {
    let Some(bytes) = buf.get(*i..*i + N) else { bail!("truncated value at offset {i}") };
    *i += N;
    Ok(bytes.try_into().unwrap())
}

fn parse_map(buf: &[u8], i: &mut usize) -> Result<Map> {
    let mut out = Vec::new();
    loop {
        let Some(&t) = buf.get(*i) else { bail!("missing end marker") };
        *i += 1;
        if t == T_END {
            return Ok(Map(out));
        }
        let key = cstr(buf, i)?;
        let val = match t {
            T_MAP => Value::Map(parse_map(buf, i)?),
            T_STR => Value::Str(cstr(buf, i)?),
            T_INT => Value::Int(i32::from_le_bytes(take(buf, i)?)),
            T_PTR => Value::Ptr(i32::from_le_bytes(take(buf, i)?)),
            T_COLOR => Value::Color(i32::from_le_bytes(take(buf, i)?)),
            T_FLOAT => Value::Float(f32::from_le_bytes(take(buf, i)?)),
            T_U64 => Value::U64(u64::from_le_bytes(take(buf, i)?)),
            other => bail!("unsupported VDF type {other} at offset {}", *i - 1),
        };
        out.push((key, val));
    }
}

pub fn dump(map: &Map) -> Vec<u8> {
    let mut b = Vec::new();
    dump_into(map, &mut b);
    b
}

fn dump_into(map: &Map, b: &mut Vec<u8>) {
    for (k, v) in &map.0 {
        let tag = match v {
            Value::Map(_) => T_MAP,
            Value::Str(_) => T_STR,
            Value::Int(_) => T_INT,
            Value::Float(_) => T_FLOAT,
            Value::Ptr(_) => T_PTR,
            Value::Color(_) => T_COLOR,
            Value::U64(_) => T_U64,
        };
        b.push(tag);
        b.extend_from_slice(k.as_bytes());
        b.push(0);
        match v {
            Value::Map(m) => dump_into(m, b),
            Value::Str(s) => {
                b.extend_from_slice(s.as_bytes());
                b.push(0);
            }
            Value::Int(n) | Value::Ptr(n) | Value::Color(n) => b.extend_from_slice(&n.to_le_bytes()),
            Value::Float(f) => b.extend_from_slice(&f.to_le_bytes()),
            Value::U64(n) => b.extend_from_slice(&n.to_le_bytes()),
        }
    }
    b.push(T_END);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Map {
        let entry = Map(vec![
            ("appid".into(), Value::Int(-1_000_000)),
            ("appname".into(), "Lanterns".into()),
            ("Exe".into(), "\"/opt/games/Lanterns/Lanterns.exe\"".into()),
            ("LastPlayTime".into(), Value::Int(0)),
            ("tags".into(), Value::Map(Map::default())),
        ]);
        Map(vec![("shortcuts".into(), Value::Map(Map(vec![("0".into(), Value::Map(entry))])))])
    }

    #[test]
    fn roundtrip_synthetic() {
        let m = sample();
        let bytes = dump(&m);
        assert_eq!(parse(&bytes).unwrap(), m);
        assert_eq!(dump(&parse(&bytes).unwrap()), bytes);
    }

    #[test]
    fn case_insensitive_keys_keep_spelling() {
        let mut m = Map(vec![("appname".into(), "A".into())]);
        assert_eq!(m.str("AppName"), "A");
        m.set("AppName", "B");
        assert_eq!(m.0[0].0, "appname");
        assert_eq!(m.str("appname"), "B");
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse(&[0x09, b'x', 0]).is_err());
        assert!(parse(&[0x02, b'x', 0, 1]).is_err());
        assert!(parse(&[0x00, b'x', 0]).is_err());
    }

    /// Byte-for-byte round trip of the real `shortcuts.vdf` files on this
    /// machine, if there are any. Read-only.
    #[test]
    fn roundtrip_real_files() {
        let env = crate::env::Env::detect();
        for root in &env.steam_roots {
            let Ok(users) = std::fs::read_dir(root.join("userdata")) else { continue };
            for u in users.flatten() {
                let p = u.path().join("config/shortcuts.vdf");
                if let Ok(bytes) = std::fs::read(&p) {
                    let m = parse(&bytes).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
                    assert_eq!(dump(&m), bytes, "{}", p.display());
                }
            }
        }
    }
}
