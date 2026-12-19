//! Game-state serialization: serde JSON vs a custom compact binary format
//! (LEB128 varints, zigzag signed ints, bit-packed flags, length-prefixed
//! records for version tolerance). Decoding reuses buffers (no steady-state
//! allocation).

use crate::common::{EngError, Result, Rng};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Item {
    pub kind: u16,
    pub count: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Player {
    pub id: u32,
    pub name: String,
    pub pos: [f32; 3],
    pub health: u16,
    pub score: i32,
    pub alive: bool,
    pub bot: bool,
    pub admin: bool,
    pub inventory: Vec<Item>,
    /// Added in schema v2; v1 data reads back as 0.
    #[serde(default)]
    pub team: u8,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Entity {
    pub id: u32,
    pub kind: u16,
    pub pos: [f32; 3],
    pub vel: [f32; 3],
    pub hp: i32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct GameState {
    pub tick: u64,
    pub seed: i64,
    pub players: Vec<Player>,
    pub entities: Vec<Entity>,
}

pub const MAGIC: &[u8; 3] = b"GDS";
pub const LATEST: u8 = 2;

pub fn gen_state(entities: usize, seed: u64) -> GameState {
    let mut r = Rng::new(seed);
    let players = (entities / 100).max(1);
    let v3 = |r: &mut Rng, s: f32| [r.range(-s, s), r.range(-s, s), r.range(-s, s)];
    GameState {
        tick: 1_000_000 + r.below(1 << 30) as u64,
        seed: r.next_u64() as i64 >> 3,
        players: (0..players as u32)
            .map(|id| Player {
                id,
                name: format!("player_{}_{}", id, r.below(100_000)),
                pos: v3(&mut r, 2000.0),
                health: r.below(101) as u16,
                score: r.below(20_000) as i32 - 5_000,
                alive: r.chance(0.9),
                bot: r.chance(0.3),
                admin: r.chance(0.02),
                inventory: (0..r.below(9))
                    .map(|_| {
                        let hi = r.below(1000) + 1;
                        Item {
                            kind: r.below(600) as u16,
                            count: 1 + r.below(hi),
                        }
                    })
                    .collect(),
                team: r.below(4) as u8,
            })
            .collect(),
        entities: (0..entities as u32)
            .map(|id| Entity {
                id: id * 3 + r.below(3),
                kind: r.below(200) as u16,
                pos: v3(&mut r, 4000.0),
                vel: v3(&mut r, 10.0),
                hp: r.below(500) as i32 - 50,
            })
            .collect(),
    }
}

// ------------------------------------------------------------------ writer

#[inline]
pub fn varint_len(mut v: u64) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        v >>= 7;
        n += 1;
    }
    n
}

#[inline]
pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

#[inline]
pub fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

#[inline]
pub fn unzigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

fn player_body_len(p: &Player, ver: u8) -> usize {
    let mut n = varint_len(p.id as u64) + varint_len(p.name.len() as u64) + p.name.len() + 12;
    n += varint_len(p.health as u64) + varint_len(zigzag(p.score as i64)) + 1;
    n += varint_len(p.inventory.len() as u64);
    for it in &p.inventory {
        n += varint_len(it.kind as u64) + varint_len(it.count as u64);
    }
    if ver >= 2 {
        n += 1;
    }
    n
}

fn entity_body_len(e: &Entity) -> usize {
    varint_len(e.id as u64) + varint_len(e.kind as u64) + 24 + varint_len(zigzag(e.hp as i64))
}

#[inline]
fn put_f32s(out: &mut Vec<u8>, v: &[f32; 3]) {
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

/// Encodes into `out` (cleared first; capacity is reused across calls).
pub fn encode(s: &GameState, ver: u8, out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(MAGIC);
    out.push(ver);
    put_varint(out, s.tick);
    put_varint(out, zigzag(s.seed));
    put_varint(out, s.players.len() as u64);
    for p in &s.players {
        put_varint(out, player_body_len(p, ver) as u64);
        put_varint(out, p.id as u64);
        put_varint(out, p.name.len() as u64);
        out.extend_from_slice(p.name.as_bytes());
        put_f32s(out, &p.pos);
        put_varint(out, p.health as u64);
        put_varint(out, zigzag(p.score as i64));
        out.push(p.alive as u8 | (p.bot as u8) << 1 | (p.admin as u8) << 2);
        put_varint(out, p.inventory.len() as u64);
        for it in &p.inventory {
            put_varint(out, it.kind as u64);
            put_varint(out, it.count as u64);
        }
        if ver >= 2 {
            out.push(p.team);
        }
    }
    put_varint(out, s.entities.len() as u64);
    for e in &s.entities {
        put_varint(out, entity_body_len(e) as u64);
        put_varint(out, e.id as u64);
        put_varint(out, e.kind as u64);
        put_f32s(out, &e.pos);
        put_f32s(out, &e.vel);
        put_varint(out, zigzag(e.hp as i64));
    }
}

// ------------------------------------------------------------------ reader

struct Cur<'a> {
    b: &'a [u8],
    i: usize,
}

fn trunc() -> EngError {
    EngError::Parse("truncated binary state".into())
}

impl<'a> Cur<'a> {
    #[inline]
    fn u8(&mut self) -> Result<u8> {
        let v = *self.b.get(self.i).ok_or_else(trunc)?;
        self.i += 1;
        Ok(v)
    }
    #[inline]
    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .i
            .checked_add(n)
            .filter(|&e| e <= self.b.len())
            .ok_or_else(trunc)?;
        let s = &self.b[self.i..end];
        self.i = end;
        Ok(s)
    }
    #[inline]
    fn varint(&mut self) -> Result<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.u8()?;
            v |= ((b & 0x7F) as u64) << shift;
            if b < 0x80 {
                return Ok(v);
            }
        }
        Err(EngError::Parse("varint overflow".into()))
    }
    #[inline]
    fn small<T: TryFrom<u64>>(&mut self, what: &str) -> Result<T> {
        T::try_from(self.varint()?).map_err(|_| EngError::Parse(format!("{what} out of range")))
    }
    #[inline]
    fn f32x3(&mut self) -> Result<[f32; 3]> {
        let b = self.bytes(12)?;
        let f = |k: usize| f32::from_le_bytes([b[k], b[k + 1], b[k + 2], b[k + 3]]);
        Ok([f(0), f(4), f(8)])
    }
    fn count(&mut self, min_item: usize) -> Result<usize> {
        let n = self.small::<usize>("count")?;
        if n.saturating_mul(min_item) > self.b.len() - self.i {
            return Err(trunc());
        }
        Ok(n)
    }
}

/// Decodes `buf` into `s`, reusing its Vec/String capacity. `reader_ver`
/// selects which fields this reader knows; unknown trailing fields in each
/// record are skipped, missing ones default.
pub fn decode_into(buf: &[u8], reader_ver: u8, s: &mut GameState) -> Result<()> {
    let mut c = Cur { b: buf, i: 0 };
    if c.bytes(3)? != MAGIC {
        return Err(EngError::Parse("bad magic".into()));
    }
    let _writer_ver = c.u8()?;
    s.tick = c.varint()?;
    s.seed = unzigzag(c.varint()?);
    let np = c.count(1)?;
    s.players.truncate(np);
    for i in 0..np {
        if i == s.players.len() {
            s.players.push(Player::default());
        }
        let p = &mut s.players[i];
        let len = c.small::<usize>("record length")?;
        let end =
            c.i.checked_add(len)
                .filter(|&e| e <= buf.len())
                .ok_or_else(trunc)?;
        let mut r = Cur {
            b: &buf[..end],
            i: c.i,
        };
        p.id = r.small("player id")?;
        let nl = r.small::<usize>("name length")?;
        let name = std::str::from_utf8(r.bytes(nl)?)
            .map_err(|_| EngError::Parse("player name is not utf-8".into()))?;
        p.name.clear();
        p.name.push_str(name);
        p.pos = r.f32x3()?;
        p.health = r.small("health")?;
        p.score = unzigzag(r.varint()?) as i32;
        let flags = r.u8()?;
        (p.alive, p.bot, p.admin) = (flags & 1 != 0, flags & 2 != 0, flags & 4 != 0);
        let ni = r.count(2)?;
        p.inventory.clear();
        for _ in 0..ni {
            p.inventory.push(Item {
                kind: r.small("item kind")?,
                count: r.small("item count")?,
            });
        }
        p.team = if reader_ver >= 2 && r.i < end {
            r.u8()?
        } else {
            0
        };
        c.i = end; // skip fields this reader does not know
    }
    let ne = c.count(1)?;
    s.entities.truncate(ne);
    for i in 0..ne {
        let len = c.small::<usize>("record length")?;
        let end =
            c.i.checked_add(len)
                .filter(|&e| e <= buf.len())
                .ok_or_else(trunc)?;
        let mut r = Cur {
            b: &buf[..end],
            i: c.i,
        };
        let e = Entity {
            id: r.small("entity id")?,
            kind: r.small("entity kind")?,
            pos: r.f32x3()?,
            vel: r.f32x3()?,
            hp: unzigzag(r.varint()?) as i32,
        };
        if i == s.entities.len() {
            s.entities.push(e);
        } else {
            s.entities[i] = e;
        }
        c.i = end;
    }
    if c.i != buf.len() {
        return Err(EngError::Parse(format!(
            "{} trailing bytes",
            buf.len() - c.i
        )));
    }
    Ok(())
}

pub fn strip_v2(s: &GameState) -> GameState {
    let mut t = s.clone();
    t.players.iter_mut().for_each(|p| p.team = 0);
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_and_zigzag_roundtrip() {
        for v in [
            0u64,
            1,
            127,
            128,
            300,
            16_383,
            16_384,
            u32::MAX as u64,
            u64::MAX,
        ] {
            let mut b = Vec::new();
            put_varint(&mut b, v);
            assert_eq!(b.len(), varint_len(v));
            assert_eq!(Cur { b: &b, i: 0 }.varint().unwrap(), v);
        }
        for v in [0i64, -1, 1, -64, 63, i64::MIN, i64::MAX] {
            assert_eq!(unzigzag(zigzag(v)), v);
        }
        assert_eq!(zigzag(-1), 1);
        assert_eq!(zigzag(1), 2);
    }

    #[test]
    fn binary_roundtrip_and_version_tolerance() {
        let s = gen_state(500, 11);
        let mut buf = Vec::new();
        encode(&s, 2, &mut buf);
        let mut d = GameState::default();
        decode_into(&buf, 2, &mut d).unwrap();
        assert_eq!(d, s);
        // old reader, new data: skips unknown `team`
        decode_into(&buf, 1, &mut d).unwrap();
        assert_eq!(d, strip_v2(&s));
        // new reader, old data: `team` defaults
        encode(&s, 1, &mut buf);
        decode_into(&buf, 2, &mut d).unwrap();
        assert_eq!(d, strip_v2(&s));
        // reuse into a larger previous state truncates correctly
        let small = gen_state(10, 1);
        encode(&small, 2, &mut buf);
        decode_into(&buf, 2, &mut d).unwrap();
        assert_eq!(d, small);
    }

    #[test]
    fn corrupt_input_is_an_error_not_a_panic() {
        let s = gen_state(50, 2);
        let mut buf = Vec::new();
        encode(&s, 2, &mut buf);
        let mut d = GameState::default();
        for cut in [0, 2, 4, 10, buf.len() / 2, buf.len() - 1] {
            assert!(decode_into(&buf[..cut], 2, &mut d).is_err(), "cut {cut}");
        }
        let mut bad = buf.clone();
        bad[0] = b'X';
        assert!(decode_into(&bad, 2, &mut d).is_err());
        bad = buf.clone();
        bad.push(0);
        assert!(decode_into(&bad, 2, &mut d).is_err());
    }

    #[test]
    fn json_roundtrip() {
        let s = gen_state(100, 3);
        let j = serde_json::to_vec(&s).unwrap();
        let d: GameState = serde_json::from_slice(&j).unwrap();
        assert_eq!(d, s);
    }
}
