//! Minimal, panic-free, bounded-depth RFC 8949 CBOR decoder (and encoder for synthetic tests).

use crate::ImportError;

const MAX_DEPTH: usize = 32;
const MAX_ITEMS: usize = 3_000_000; // 256-frame × 2048-sample wavetables, or ~30 s of embedded stereo audio at 48 kHz.

/// Decoded CBOR value.
#[derive(Clone, Debug, PartialEq)]
pub enum CborValue {
    Int(i64),
    Float(f64),
    Bool(bool),
    Null,
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<CborValue>),
    Map(Vec<(String, CborValue)>),
}

impl CborValue {
    /// Look up a text key in a CBOR map.
    pub fn get(&self, key: &str) -> Option<&CborValue> {
        if let Self::Map(entries) = self {
            entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
        } else {
            None
        }
    }

    /// The text keys of a CBOR map (empty for any other value).
    pub fn keys(&self) -> Vec<String> {
        match self {
            Self::Map(entries) => entries.iter().map(|(k, _)| k.clone()).collect(),
            _ => Vec::new(),
        }
    }

    /// Return numeric value as `f32` (for Int or Float).
    pub fn as_f32(&self) -> Option<f32> {
        match *self {
            Self::Int(i) => Some(i as f32),
            Self::Float(f) if f.is_finite() => Some(f as f32),
            Self::Bool(b) => Some(if b { 1.0 } else { 0.0 }),
            _ => None,
        }
    }

    /// Return integer value as `i64`.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::Int(i) => Some(i),
            Self::Float(f) if f.is_finite() => Some(f as i64),
            _ => None,
        }
    }

    /// Return text string slice.
    pub fn as_str(&self) -> Option<&str> {
        if let Self::Text(s) = self {
            Some(s.as_str())
        } else {
            None
        }
    }

    /// Return array slice.
    pub fn as_array(&self) -> Option<&[CborValue]> {
        if let Self::Array(a) = self {
            Some(a.as_slice())
        } else {
            None
        }
    }
}

/// Decode a single CBOR item from `bytes`. Never panics; enforces depth and size caps.
pub fn decode(bytes: &[u8]) -> Result<CborValue, ImportError> {
    let mut pos = 0usize;
    decode_item(bytes, &mut pos, 0)
}

fn read_u8(b: &[u8], pos: &mut usize) -> Result<u8, ImportError> {
    let v = *b.get(*pos).ok_or_else(|| ImportError::InvalidContainer("unexpected EOF in CBOR".into()))?;
    *pos += 1;
    Ok(v)
}

fn read_exact<'a>(b: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], ImportError> {
    let end = pos.checked_add(n).ok_or_else(|| ImportError::InvalidContainer("CBOR length overflow".into()))?;
    if end > b.len() {
        return Err(ImportError::InvalidContainer("truncated CBOR payload".into()));
    }
    let s = &b[*pos..end];
    *pos = end;
    Ok(s)
}

fn read_uint(b: &[u8], pos: &mut usize, ai: u8) -> Result<u64, ImportError> {
    match ai {
        0..=23 => Ok(ai as u64),
        24 => Ok(read_u8(b, pos)? as u64),
        25 => {
            let s = read_exact(b, pos, 2)?;
            Ok(u16::from_be_bytes([s[0], s[1]]) as u64)
        }
        26 => {
            let s = read_exact(b, pos, 4)?;
            Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]) as u64)
        }
        27 => {
            let s = read_exact(b, pos, 8)?;
            Ok(u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
        }
        _ => Err(ImportError::InvalidContainer(format!("unsupported CBOR additional info {ai}"))),
    }
}

fn decode_f16(bits: u16) -> f64 {
    let sign = ((bits >> 15) & 1) as u32;
    let exp = ((bits >> 10) & 0x1F) as i32;
    let mant = (bits & 0x03FF) as u32;
    let val = if exp == 0 {
        (mant as f64) * 2.0f64.powi(-24)
    } else if exp == 31 {
        if mant == 0 {
            f64::INFINITY
        } else {
            f64::NAN
        }
    } else {
        (1.0 + mant as f64 / 1024.0) * 2.0f64.powi(exp - 15)
    };
    if sign != 0 {
        -val
    } else {
        val
    }
}

fn decode_item(b: &[u8], pos: &mut usize, depth: usize) -> Result<CborValue, ImportError> {
    if depth > MAX_DEPTH {
        return Err(ImportError::InvalidContainer("CBOR nesting depth exceeded".into()));
    }
    let ib = read_u8(b, pos)?;
    let major = ib >> 5;
    let ai = ib & 0x1F;
    match major {
        0 => Ok(CborValue::Int(read_uint(b, pos, ai)? as i64)),
        1 => {
            let v = read_uint(b, pos, ai)?;
            Ok(CborValue::Int(-1 - v as i64))
        }
        2 => {
            if ai == 31 {
                let mut out = Vec::new();
                while *b.get(*pos).ok_or_else(|| ImportError::InvalidContainer("EOF in indef bytes".into()))? != 0xFF {
                    if let CborValue::Bytes(chunk) = decode_item(b, pos, depth + 1)? {
                        out.extend_from_slice(&chunk);
                    }
                }
                *pos += 1;
                Ok(CborValue::Bytes(out))
            } else {
                let n = read_uint(b, pos, ai)? as usize;
                Ok(CborValue::Bytes(read_exact(b, pos, n)?.to_vec()))
            }
        }
        3 => {
            if ai == 31 {
                let mut out = String::new();
                while *b.get(*pos).ok_or_else(|| ImportError::InvalidContainer("EOF in indef text".into()))? != 0xFF {
                    if let CborValue::Text(chunk) = decode_item(b, pos, depth + 1)? {
                        out.push_str(&chunk);
                    }
                }
                *pos += 1;
                Ok(CborValue::Text(out))
            } else {
                let n = read_uint(b, pos, ai)? as usize;
                let s = std::str::from_utf8(read_exact(b, pos, n)?)
                    .map_err(|_| ImportError::InvalidContainer("invalid UTF-8 in CBOR text".into()))?;
                Ok(CborValue::Text(s.to_string()))
            }
        }
        4 => {
            let mut items = Vec::new();
            if ai == 31 {
                while *b.get(*pos).ok_or_else(|| ImportError::InvalidContainer("EOF in indef array".into()))? != 0xFF {
                    if items.len() >= MAX_ITEMS {
                        return Err(ImportError::InvalidContainer("CBOR array exceeds limit".into()));
                    }
                    items.push(decode_item(b, pos, depth + 1)?);
                }
                *pos += 1;
            } else {
                let n = read_uint(b, pos, ai)? as usize;
                if n > MAX_ITEMS {
                    return Err(ImportError::InvalidContainer("CBOR array exceeds limit".into()));
                }
                items.reserve(n.min(4096));
                for _ in 0..n {
                    items.push(decode_item(b, pos, depth + 1)?);
                }
            }
            Ok(CborValue::Array(items))
        }
        5 => {
            let mut entries = Vec::new();
            let key_to_string = |k: CborValue| match k {
                CborValue::Text(s) => s,
                CborValue::Int(i) => i.to_string(),
                _ => String::new(),
            };
            if ai == 31 {
                while *b.get(*pos).ok_or_else(|| ImportError::InvalidContainer("EOF in indef map".into()))? != 0xFF {
                    if entries.len() >= MAX_ITEMS {
                        return Err(ImportError::InvalidContainer("CBOR map exceeds limit".into()));
                    }
                    let k = decode_item(b, pos, depth + 1)?;
                    let v = decode_item(b, pos, depth + 1)?;
                    entries.push((key_to_string(k), v));
                }
                *pos += 1;
            } else {
                let n = read_uint(b, pos, ai)? as usize;
                if n > MAX_ITEMS {
                    return Err(ImportError::InvalidContainer("CBOR map exceeds limit".into()));
                }
                entries.reserve(n.min(1024));
                for _ in 0..n {
                    let k = decode_item(b, pos, depth + 1)?;
                    let v = decode_item(b, pos, depth + 1)?;
                    entries.push((key_to_string(k), v));
                }
            }
            Ok(CborValue::Map(entries))
        }
        6 => {
            // Semantic tag: consume tag number and decode tagged payload.
            let _ = read_uint(b, pos, ai)?;
            decode_item(b, pos, depth + 1)
        }
        7 => match ai {
            20 => Ok(CborValue::Bool(false)),
            21 => Ok(CborValue::Bool(true)),
            22 | 23 => Ok(CborValue::Null),
            24 => {
                let _ = read_u8(b, pos)?;
                Ok(CborValue::Null)
            }
            25 => {
                let s = read_exact(b, pos, 2)?;
                Ok(CborValue::Float(decode_f16(u16::from_be_bytes([s[0], s[1]]))))
            }
            26 => {
                let s = read_exact(b, pos, 4)?;
                Ok(CborValue::Float(f32::from_be_bytes([s[0], s[1], s[2], s[3]]) as f64))
            }
            27 => {
                let s = read_exact(b, pos, 8)?;
                Ok(CborValue::Float(f64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])))
            }
            _ => Err(ImportError::InvalidContainer(format!("unsupported CBOR simple {ai}"))),
        },
        _ => unreachable!(),
    }
}

/// Minimal CBOR encoder used for building synthetic Serum 2 test containers.
pub fn encode(v: &CborValue) -> Vec<u8> {
    let mut out = Vec::new();
    encode_into(v, &mut out);
    out
}

fn write_head(out: &mut Vec<u8>, major: u8, n: u64) {
    let m = major << 5;
    if n < 24 {
        out.push(m | n as u8);
    } else if n <= u8::MAX as u64 {
        out.push(m | 24);
        out.push(n as u8);
    } else if n <= u16::MAX as u64 {
        out.push(m | 25);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else if n <= u32::MAX as u64 {
        out.push(m | 26);
        out.extend_from_slice(&(n as u32).to_be_bytes());
    } else {
        out.push(m | 27);
        out.extend_from_slice(&n.to_be_bytes());
    }
}

fn encode_into(v: &CborValue, out: &mut Vec<u8>) {
    match v {
        CborValue::Int(i) if *i >= 0 => write_head(out, 0, *i as u64),
        CborValue::Int(i) => write_head(out, 1, (-1 - *i) as u64),
        CborValue::Float(f) => {
            out.push((7 << 5) | 26);
            out.extend_from_slice(&(*f as f32).to_be_bytes());
        }
        CborValue::Bool(false) => out.push((7 << 5) | 20),
        CborValue::Bool(true) => out.push((7 << 5) | 21),
        CborValue::Null => out.push((7 << 5) | 22),
        CborValue::Bytes(b) => {
            write_head(out, 2, b.len() as u64);
            out.extend_from_slice(b);
        }
        CborValue::Text(s) => {
            write_head(out, 3, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        CborValue::Array(items) => {
            write_head(out, 4, items.len() as u64);
            for item in items {
                encode_into(item, out);
            }
        }
        CborValue::Map(entries) => {
            write_head(out, 5, entries.len() as u64);
            for (k, val) in entries {
                write_head(out, 3, k.len() as u64);
                out.extend_from_slice(k.as_bytes());
                encode_into(val, out);
            }
        }
    }
}
