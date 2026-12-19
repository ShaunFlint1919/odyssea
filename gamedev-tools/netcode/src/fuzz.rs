//! Packet-protocol fuzzer. A packet format is described in TOML (fixed ints,
//! LEB128 varints, length-prefixed byte blobs and strings, constants). The
//! tool generates valid packets, mutates them, and runs both through a
//! bounds-checked reference parser (and optionally a naive indexing parser to
//! demonstrate panic detection). Checks: valid packets parse and round-trip,
//! nothing panics, no non-canonical encoding is accepted, and the worst-case
//! packet fits `max_size`.

use crate::common::{NetError, Result, Rng};
use serde::{Deserialize, Serialize};
use std::panic::{catch_unwind, AssertUnwindSafe};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    U8,
    U16,
    U32,
    Varint,
    Bytes,
    Str,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FieldDef {
    pub name: String,
    pub kind: Kind,
    /// Inclusive max for integers; max length for bytes/str.
    #[serde(default)]
    pub max: Option<u64>,
    /// Required constant value (integers only).
    #[serde(default)]
    pub expect: Option<u64>,
    /// For `bytes`: name of an earlier integer field holding the length.
    #[serde(default)]
    pub len_field: Option<String>,
    /// For `bytes`: fixed length.
    #[serde(default)]
    pub len: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PacketSchema {
    pub name: String,
    pub max_size: usize,
    pub fields: Vec<FieldDef>,
}

/// Validated schema with resolved length-field indices.
#[derive(Debug, Clone)]
pub struct Compiled {
    pub schema: PacketSchema,
    len_idx: Vec<Option<usize>>,
    /// field i is the length of field `is_len_of[i]`
    is_len_of: Vec<Option<usize>>,
}

const VARINT_MAX_BYTES: usize = 5;

fn int_limit(k: Kind) -> u64 {
    match k {
        Kind::U8 => 0xFF,
        Kind::U16 => 0xFFFF,
        Kind::U32 | Kind::Varint => 0xFFFF_FFFF,
        _ => 0,
    }
}

fn varint_len(mut v: u64) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        v >>= 7;
        n += 1;
    }
    n
}

impl Compiled {
    pub fn new(schema: PacketSchema) -> Result<Compiled> {
        let n = schema.fields.len();
        if n == 0 {
            return Err(NetError::Invalid("packet has no fields".into()));
        }
        let mut len_idx = vec![None; n];
        let mut is_len_of = vec![None; n];
        for (i, f) in schema.fields.iter().enumerate() {
            let is_int = int_limit(f.kind) > 0;
            if let Some(m) = f.max {
                if is_int && m > int_limit(f.kind) {
                    return Err(NetError::Invalid(format!(
                        "{}: max exceeds type range",
                        f.name
                    )));
                }
            }
            if f.expect.is_some() && !is_int {
                return Err(NetError::Invalid(format!(
                    "{}: expect only on integers",
                    f.name
                )));
            }
            match f.kind {
                Kind::Bytes => match (&f.len_field, f.len) {
                    (Some(lf), None) => {
                        let j = schema.fields[..i]
                            .iter()
                            .position(|g| &g.name == lf)
                            .ok_or_else(|| {
                                NetError::Invalid(format!(
                                    "{}: len_field '{lf}' must name an earlier field",
                                    f.name
                                ))
                            })?;
                        let g = &schema.fields[j];
                        if int_limit(g.kind) == 0 || g.expect.is_some() || is_len_of[j].is_some() {
                            return Err(NetError::Invalid(format!(
                                "{}: len_field '{lf}' must be a free integer used once",
                                f.name
                            )));
                        }
                        len_idx[i] = Some(j);
                        is_len_of[j] = Some(i);
                    }
                    (None, Some(_)) => {}
                    _ => {
                        return Err(NetError::Invalid(format!(
                            "{}: bytes needs exactly one of len_field / len",
                            f.name
                        )))
                    }
                },
                Kind::Str if f.max.is_none() => {
                    return Err(NetError::Invalid(format!("{}: str needs max", f.name)))
                }
                _ => {}
            }
        }
        Ok(Compiled {
            schema,
            len_idx,
            is_len_of,
        })
    }

    fn field_max(&self, i: usize) -> u64 {
        let f = &self.schema.fields[i];
        let own = f.max.unwrap_or(int_limit(f.kind));
        match self.is_len_of[i] {
            Some(b) => own.min(self.schema.fields[b].max.unwrap_or(own)),
            None => own,
        }
    }

    /// Largest valid encoding size.
    pub fn worst_case_size(&self) -> usize {
        (0..self.schema.fields.len())
            .map(|i| {
                let f = &self.schema.fields[i];
                match f.kind {
                    Kind::U8 => 1,
                    Kind::U16 => 2,
                    Kind::U32 => 4,
                    Kind::Varint => varint_len(f.expect.unwrap_or(self.field_max(i))),
                    Kind::Bytes => match (self.len_idx[i], f.len) {
                        (Some(j), _) => self.field_max(j) as usize,
                        (_, Some(l)) => l as usize,
                        _ => 0,
                    },
                    Kind::Str => {
                        let m = f.max.unwrap_or(0);
                        varint_len(m) + m as usize
                    }
                }
            })
            .sum()
    }

    /// Generate a valid packet into `out`.
    pub fn generate(&self, rng: &mut Rng, out: &mut Vec<u8>, ints: &mut [u64]) {
        out.clear();
        for (i, f) in self.schema.fields.iter().enumerate() {
            match f.kind {
                Kind::U8 | Kind::U16 | Kind::U32 | Kind::Varint => {
                    let v = f.expect.unwrap_or_else(|| rng.range(0, self.field_max(i)));
                    ints[i] = v;
                    write_int(out, f.kind, v);
                }
                Kind::Bytes => {
                    let len = match (self.len_idx[i], f.len) {
                        (Some(j), _) => ints[j],
                        (_, Some(l)) => l,
                        _ => 0,
                    };
                    for _ in 0..len {
                        out.push(rng.next_u64() as u8);
                    }
                }
                Kind::Str => {
                    let len = rng.range(0, f.max.unwrap_or(0));
                    write_int(out, Kind::Varint, len);
                    for _ in 0..len {
                        out.push(b'a' + (rng.next_u64() % 26) as u8);
                    }
                }
            }
        }
    }
}

fn write_int(out: &mut Vec<u8>, k: Kind, v: u64) {
    match k {
        Kind::U8 => out.push(v as u8),
        Kind::U16 => out.extend_from_slice(&(v as u16).to_le_bytes()),
        Kind::U32 => out.extend_from_slice(&(v as u32).to_le_bytes()),
        _ => {
            let mut v = v;
            loop {
                let b = (v & 0x7F) as u8;
                v >>= 7;
                if v == 0 {
                    out.push(b);
                    break;
                }
                out.push(b | 0x80);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    #[error("truncated at byte {0}")]
    Truncated(usize),
    #[error("constant mismatch in field {0}")]
    BadConst(usize),
    #[error("value out of range in field {0}")]
    OutOfRange(usize),
    #[error("malformed or overlong varint in field {0}")]
    BadVarint(usize),
    #[error("invalid utf-8 in field {0}")]
    Utf8(usize),
    #[error("trailing bytes")]
    Trailing,
    #[error("packet larger than max_size")]
    TooLarge,
}

impl ParseError {
    pub fn label(&self) -> &'static str {
        match self {
            ParseError::Truncated(_) => "truncated",
            ParseError::BadConst(_) => "bad_const",
            ParseError::OutOfRange(_) => "out_of_range",
            ParseError::BadVarint(_) => "bad_varint",
            ParseError::Utf8(_) => "utf8",
            ParseError::Trailing => "trailing",
            ParseError::TooLarge => "too_large",
        }
    }
}

/// Parsed field: integer value or (start, len) slice of the input.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Parsed {
    pub int: u64,
    pub start: usize,
    pub len: usize,
}

/// Bounds-checked reference parser. `out` is reused (no per-packet allocation
/// once it has capacity for every field).
pub fn parse(
    c: &Compiled,
    buf: &[u8],
    out: &mut Vec<Parsed>,
) -> std::result::Result<(), ParseError> {
    out.clear();
    if buf.len() > c.schema.max_size {
        return Err(ParseError::TooLarge);
    }
    let mut pos = 0usize;
    for (i, f) in c.schema.fields.iter().enumerate() {
        let take = |pos: &mut usize, n: usize| -> std::result::Result<&[u8], ParseError> {
            let end = pos.checked_add(n).ok_or(ParseError::Truncated(*pos))?;
            let s = buf.get(*pos..end).ok_or(ParseError::Truncated(*pos))?;
            *pos = end;
            Ok(s)
        };
        let mut p = Parsed::default();
        match f.kind {
            Kind::U8 | Kind::U16 | Kind::U32 | Kind::Varint => {
                let v = match f.kind {
                    Kind::U8 => u64::from(take(&mut pos, 1)?[0]),
                    Kind::U16 => {
                        let s = take(&mut pos, 2)?;
                        u64::from(u16::from_le_bytes([s[0], s[1]]))
                    }
                    Kind::U32 => {
                        let s = take(&mut pos, 4)?;
                        u64::from(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
                    }
                    _ => read_varint(buf, &mut pos, i)?,
                };
                if let Some(e) = f.expect {
                    if v != e {
                        return Err(ParseError::BadConst(i));
                    }
                }
                if v > c.field_max(i) {
                    return Err(ParseError::OutOfRange(i));
                }
                p.int = v;
            }
            Kind::Bytes => {
                let len = match (c.len_idx[i], f.len) {
                    (Some(j), _) => out[j].int,
                    (_, Some(l)) => l,
                    _ => 0,
                } as usize;
                p.start = pos;
                take(&mut pos, len)?;
                p.len = len;
            }
            Kind::Str => {
                let len = read_varint(buf, &mut pos, i)?;
                if len > f.max.unwrap_or(0) {
                    return Err(ParseError::OutOfRange(i));
                }
                p.start = pos;
                let s = take(&mut pos, len as usize)?;
                std::str::from_utf8(s).map_err(|_| ParseError::Utf8(i))?;
                p.len = len as usize;
            }
        }
        out.push(p);
    }
    if pos != buf.len() {
        return Err(ParseError::Trailing);
    }
    Ok(())
}

fn read_varint(buf: &[u8], pos: &mut usize, field: usize) -> std::result::Result<u64, ParseError> {
    let mut v = 0u64;
    for k in 0..VARINT_MAX_BYTES {
        let b = *buf.get(*pos).ok_or(ParseError::Truncated(*pos))?;
        *pos += 1;
        v |= u64::from(b & 0x7F) << (7 * k);
        if b & 0x80 == 0 {
            // reject non-canonical encodings (trailing zero group) and > u32
            if (k > 0 && b == 0) || v > 0xFFFF_FFFF {
                return Err(ParseError::BadVarint(field));
            }
            return Ok(v);
        }
    }
    Err(ParseError::BadVarint(field))
}

/// A deliberately naive parser that indexes without bounds checks (panics on
/// short input). Used to prove the fuzzer catches panics.
pub fn parse_naive(
    c: &Compiled,
    buf: &[u8],
    out: &mut Vec<Parsed>,
) -> std::result::Result<(), ParseError> {
    out.clear();
    let mut pos = 0usize;
    for (i, f) in c.schema.fields.iter().enumerate() {
        let mut p = Parsed::default();
        match f.kind {
            Kind::U8 => {
                p.int = u64::from(buf[pos]);
                pos += 1;
            }
            Kind::U16 => {
                p.int = u64::from(u16::from_le_bytes([buf[pos], buf[pos + 1]]));
                pos += 2;
            }
            Kind::U32 => {
                p.int = u64::from(u32::from_le_bytes([
                    buf[pos],
                    buf[pos + 1],
                    buf[pos + 2],
                    buf[pos + 3],
                ]));
                pos += 4;
            }
            Kind::Varint | Kind::Str => {
                let mut shift = 0;
                loop {
                    let b = buf[pos];
                    pos += 1;
                    p.int |= u64::from(b & 0x7F) << shift;
                    shift += 7;
                    if b & 0x80 == 0 || shift > 63 {
                        break;
                    }
                }
                if f.kind == Kind::Str {
                    let s = &buf[pos..pos + p.int as usize];
                    p.start = pos;
                    p.len = s.len();
                    pos += s.len();
                }
            }
            Kind::Bytes => {
                let len = match (c.len_idx[i], f.len) {
                    (Some(j), _) => out[j].int,
                    (_, Some(l)) => l,
                    _ => 0,
                } as usize;
                let s = &buf[pos..pos + len];
                p.start = pos;
                p.len = s.len();
                pos += len;
            }
        }
        out.push(p);
    }
    Ok(())
}

/// Re-encode parsed fields (canonical form) into `out`.
pub fn encode(c: &Compiled, src: &[u8], parsed: &[Parsed], out: &mut Vec<u8>) {
    out.clear();
    for (f, p) in c.schema.fields.iter().zip(parsed) {
        match f.kind {
            Kind::Bytes => out.extend_from_slice(&src[p.start..p.start + p.len]),
            Kind::Str => {
                write_int(out, Kind::Varint, p.len as u64);
                out.extend_from_slice(&src[p.start..p.start + p.len]);
            }
            k => write_int(out, k, p.int),
        }
    }
}

pub const MUTATIONS: [&str; 8] = [
    "bitflip",
    "truncate",
    "append",
    "insert",
    "delete",
    "saturate",
    "overlong_varint",
    "duplicate",
];

/// Apply mutation `m` in place.
pub fn mutate(m: usize, rng: &mut Rng, buf: &mut Vec<u8>) {
    let len = buf.len();
    let pick = |rng: &mut Rng, n: usize| {
        if n == 0 {
            0
        } else {
            rng.range(0, n as u64 - 1) as usize
        }
    };
    match m {
        0 => {
            for _ in 0..rng.range(1, 3) {
                if len > 0 {
                    let i = pick(rng, len);
                    buf[i] ^= 1 << rng.range(0, 7);
                }
            }
        }
        1 => buf.truncate(pick(rng, len)),
        2 => {
            for _ in 0..rng.range(1, 8) {
                buf.push(rng.next_u64() as u8);
            }
        }
        3 => {
            let i = pick(rng, len + 1);
            buf.insert(i, rng.next_u64() as u8);
        }
        4 => {
            if len > 0 {
                let i = pick(rng, len);
                buf.remove(i);
            }
        }
        5 => {
            let i = pick(rng, len);
            for b in buf.iter_mut().take((i + 4).min(len)).skip(i) {
                *b = 0xFF;
            }
        }
        6 => {
            let i = pick(rng, len + 1);
            buf.insert(i, 0x80);
        }
        _ => {
            if len > 1 {
                let a = pick(rng, len);
                let n = rng.range(1, (len - a).min(8) as u64) as usize;
                for k in 0..n {
                    let b = buf[a + k];
                    buf.push(b);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParserKind {
    Reference,
    Naive,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct MutationStats {
    pub name: String,
    pub accepted: u64,
    pub rejected: u64,
    pub panicked: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FuzzReport {
    pub schema: String,
    pub parser: ParserKind,
    pub iterations: u64,
    pub worst_case_size: usize,
    pub max_size: usize,
    pub valid_ok: u64,
    pub valid_failed: u64,
    pub roundtrip_failures: u64,
    pub noncanonical_accepted: u64,
    pub panics: u64,
    pub reject_reasons: Vec<(String, u64)>,
    pub mutations: Vec<MutationStats>,
    pub first_panic_hex: Option<String>,
    pub pass: bool,
}

/// Run one parse inside `catch_unwind`; returns None on panic.
pub fn guarded_parse(
    c: &Compiled,
    which: ParserKind,
    buf: &[u8],
    out: &mut Vec<Parsed>,
) -> Option<std::result::Result<(), ParseError>> {
    catch_unwind(AssertUnwindSafe(|| match which {
        ParserKind::Reference => parse(c, buf, out),
        ParserKind::Naive => parse_naive(c, buf, out),
    }))
    .ok()
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn fuzz(c: &Compiled, which: ParserKind, iterations: u64, seed: u64) -> FuzzReport {
    let mut rng = Rng::new(seed);
    let n = c.schema.fields.len();
    let cap = c.worst_case_size() * 2 + 64;
    let mut pkt = Vec::with_capacity(cap);
    let mut re = Vec::with_capacity(cap);
    let mut ints = vec![0u64; n];
    let mut parsed = Vec::with_capacity(n);
    let mut stats: Vec<MutationStats> = MUTATIONS
        .iter()
        .map(|m| MutationStats {
            name: (*m).to_string(),
            ..Default::default()
        })
        .collect();
    let mut reasons = [0u64; 7];
    let reason_names = [
        "truncated",
        "bad_const",
        "out_of_range",
        "bad_varint",
        "utf8",
        "trailing",
        "too_large",
    ];
    let (mut valid_ok, mut valid_failed, mut rt_fail, mut noncanon, mut panics) = (0, 0, 0, 0, 0);
    let mut first_panic = None;
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    for _ in 0..iterations {
        c.generate(&mut rng, &mut pkt, &mut ints);
        let fits = pkt.len() <= c.schema.max_size;
        match guarded_parse(c, which, &pkt, &mut parsed) {
            None => {
                panics += 1;
                first_panic.get_or_insert_with(|| hex(&pkt));
            }
            Some(Ok(())) => {
                valid_ok += 1;
                encode(c, &pkt, &parsed, &mut re);
                if re != pkt {
                    rt_fail += 1;
                }
            }
            Some(Err(_)) if !fits => {} // reported via worst_case_size
            Some(Err(_)) => valid_failed += 1,
        }
        let m = rng.range(0, MUTATIONS.len() as u64 - 1) as usize;
        mutate(m, &mut rng, &mut pkt);
        match guarded_parse(c, which, &pkt, &mut parsed) {
            None => {
                stats[m].panicked += 1;
                panics += 1;
                first_panic.get_or_insert_with(|| hex(&pkt));
            }
            Some(Ok(())) => {
                stats[m].accepted += 1;
                if which == ParserKind::Reference {
                    encode(c, &pkt, &parsed, &mut re);
                    if re != pkt {
                        noncanon += 1;
                    }
                }
            }
            Some(Err(e)) => {
                stats[m].rejected += 1;
                if let Some(k) = reason_names.iter().position(|r| *r == e.label()) {
                    reasons[k] += 1;
                }
            }
        }
    }
    std::panic::set_hook(prev_hook);
    let worst = c.worst_case_size();
    FuzzReport {
        schema: c.schema.name.clone(),
        parser: which,
        iterations,
        worst_case_size: worst,
        max_size: c.schema.max_size,
        valid_ok,
        valid_failed,
        roundtrip_failures: rt_fail,
        noncanonical_accepted: noncanon,
        panics,
        reject_reasons: reason_names
            .iter()
            .zip(reasons)
            .filter(|(_, n)| *n > 0)
            .map(|(r, n)| ((*r).to_string(), n))
            .collect(),
        mutations: stats,
        first_panic_hex: first_panic,
        pass: panics == 0
            && valid_failed == 0
            && rt_fail == 0
            && noncanon == 0
            && worst <= c.schema.max_size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = r#"
name = "move"
max_size = 128
[[fields]]
name = "magic"
kind = "u16"
expect = 48879
[[fields]]
name = "seq"
kind = "u32"
[[fields]]
name = "count"
kind = "varint"
max = 40
[[fields]]
name = "moves"
kind = "bytes"
len_field = "count"
[[fields]]
name = "tag"
kind = "str"
max = 16
"#;

    fn compiled() -> Compiled {
        Compiled::new(toml::from_str(SCHEMA).unwrap()).unwrap()
    }

    #[test]
    fn reference_parser_survives_fuzzing() {
        let r = fuzz(&compiled(), ParserKind::Reference, 3000, 1);
        assert_eq!(r.panics, 0);
        assert_eq!(r.valid_failed, 0);
        assert_eq!(r.roundtrip_failures, 0);
        assert_eq!(r.noncanonical_accepted, 0);
        assert!(r.pass);
        assert_eq!(r.worst_case_size, 2 + 4 + 1 + 40 + 1 + 16);
    }

    #[test]
    fn naive_parser_panics_are_caught() {
        let r = fuzz(&compiled(), ParserKind::Naive, 2000, 1);
        assert!(r.panics > 0);
        assert!(!r.pass);
        assert!(r.first_panic_hex.is_some());
    }

    #[test]
    fn overlong_varint_rejected() {
        let mut pos = 0;
        assert_eq!(
            read_varint(&[0x80, 0x00], &mut pos, 0),
            Err(ParseError::BadVarint(0))
        );
        let mut pos = 0;
        assert_eq!(read_varint(&[0xAC, 0x02], &mut pos, 0), Ok(300));
        let mut pos = 0;
        assert!(read_varint(&[0xFF; 6], &mut pos, 0).is_err());
    }

    #[test]
    fn bad_len_field_rejected() {
        let s: PacketSchema = toml::from_str(
            "name='x'\nmax_size=10\n[[fields]]\nname='b'\nkind='bytes'\nlen_field='n'\n[[fields]]\nname='n'\nkind='u8'\n",
        )
        .unwrap();
        assert!(Compiled::new(s).is_err());
    }
}
