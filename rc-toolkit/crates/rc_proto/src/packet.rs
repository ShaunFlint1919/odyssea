//! UDP game packets.
//!
//! Header: `'R' 'C' | protocol u8 | kind u8`, then a kind-specific body.
//! Inputs are sent redundantly (the last N ticks every packet) so a single
//! lost datagram never costs the server an input.

use rc_core::binio::{BinError, Reader, Writer};
use rc_core::physics::CarState;
use rc_core::rules::LapTracker;
use rc_core::{Ang, ControlInput, Fx, V2};
use thiserror::Error;

pub const PROTOCOL_VERSION: u8 = 1;
pub const MAX_REDUNDANT_INPUTS: usize = 16;
pub const MAX_CARS: usize = 16;
/// Conservative payload limit to stay under typical path MTU.
pub const MAX_DATAGRAM: usize = 1200;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtoError {
    #[error("datagram too short ({0} bytes)")]
    TooShort(usize),
    #[error("not an RC packet (bad header)")]
    BadHeader,
    #[error("protocol version {found} not supported (expected {expected})")]
    Version { found: u8, expected: u8 },
    #[error("unknown packet kind {0}")]
    UnknownKind(u8),
    #[error("{what} count {count} exceeds limit {limit}")]
    TooMany {
        what: &'static str,
        count: usize,
        limit: usize,
    },
    #[error("invalid input at index {index}: {reason}")]
    InvalidInput { index: usize, reason: String },
    #[error(transparent)]
    Bin(#[from] BinError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PacketKind {
    Hello = 1,
    Welcome = 2,
    Input = 3,
    Snapshot = 4,
    Ping = 5,
    Pong = 6,
    Disconnect = 7,
}

impl PacketKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        use PacketKind::*;
        [Hello, Welcome, Input, Snapshot, Ping, Pong, Disconnect]
            .into_iter()
            .find(|k| *k as u8 == v)
    }
    pub fn name(self) -> &'static str {
        match self {
            PacketKind::Hello => "hello",
            PacketKind::Welcome => "welcome",
            PacketKind::Input => "input",
            PacketKind::Snapshot => "snapshot",
            PacketKind::Ping => "ping",
            PacketKind::Pong => "pong",
            PacketKind::Disconnect => "disconnect",
        }
    }
}

/// Quantized per-car state for snapshots (positions keep full Q16 precision
/// so the client can snap to authoritative state without drift).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CarSnapshot {
    pub id: u8,
    pub pos: V2,
    pub heading: u16,
    pub speed: Fx,
    pub lateral: Fx,
    /// Nitro tank as a fraction of capacity, 0..=65535.
    pub nitro_frac: u16,
    pub lap: u8,
    pub next_cp: u8,
}

impl CarSnapshot {
    pub const WIRE_SIZE: usize = 1 + 8 + 2 + 4 + 4 + 2 + 1 + 1;

    pub fn from_state(id: u8, s: &CarState, laps: &LapTracker, nitro_capacity: Fx) -> Self {
        let frac = if nitro_capacity.0 > 0 {
            (s.nitro / nitro_capacity).clamp(Fx::ZERO, Fx::ONE)
        } else {
            Fx::ZERO
        };
        CarSnapshot {
            id,
            pos: s.pos,
            heading: s.heading.0,
            speed: s.speed,
            lateral: s.lateral,
            nitro_frac: (frac.0.min(65535)) as u16,
            lap: laps.current_lap().min(255) as u8,
            next_cp: laps.next_cp.min(255) as u8,
        }
    }
    pub fn heading(&self) -> Ang {
        Ang(self.heading)
    }
    fn write(&self, w: &mut Writer) {
        w.u8(self.id);
        w.v2(self.pos);
        w.u16(self.heading);
        w.fx(self.speed);
        w.fx(self.lateral);
        w.u16(self.nitro_frac);
        w.u8(self.lap);
        w.u8(self.next_cp);
    }
    fn read(r: &mut Reader) -> Result<Self, BinError> {
        Ok(CarSnapshot {
            id: r.u8()?,
            pos: r.v2()?,
            heading: r.u16()?,
            speed: r.fx()?,
            lateral: r.fx()?,
            nitro_frac: r.u16()?,
            lap: r.u8()?,
            next_cp: r.u8()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldSnapshot {
    pub server_tick: u32,
    /// Last input tick the server applied for the receiving client
    /// (drives client-side prediction reconciliation).
    pub ack_input_tick: u32,
    pub cars: Vec<CarSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet {
    Hello {
        client_id: u32,
        session_token: u64,
    },
    Welcome {
        slot: u8,
        server_tick: u32,
        tick_rate: u16,
    },
    /// `inputs[i]` is the input for tick `first_tick + i`.
    Input {
        ack_snapshot: u32,
        first_tick: u32,
        inputs: Vec<ControlInput>,
    },
    Snapshot(WorldSnapshot),
    Ping {
        nonce: u32,
        client_time_ms: u32,
    },
    Pong {
        nonce: u32,
        client_time_ms: u32,
        server_tick: u32,
    },
    Disconnect {
        reason: u8,
    },
}

/// Reads only the header; used by `lag-proxy` for per-kind policies/stats.
pub fn peek_kind(buf: &[u8]) -> Option<PacketKind> {
    if buf.len() >= 4 && buf[0] == b'R' && buf[1] == b'C' {
        PacketKind::from_u8(buf[3])
    } else {
        None
    }
}

impl Packet {
    pub fn kind(&self) -> PacketKind {
        match self {
            Packet::Hello { .. } => PacketKind::Hello,
            Packet::Welcome { .. } => PacketKind::Welcome,
            Packet::Input { .. } => PacketKind::Input,
            Packet::Snapshot(_) => PacketKind::Snapshot,
            Packet::Ping { .. } => PacketKind::Ping,
            Packet::Pong { .. } => PacketKind::Pong,
            Packet::Disconnect { .. } => PacketKind::Disconnect,
        }
    }

    /// Encodes into `out` (cleared first) so callers can reuse one buffer.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.clear();
        let mut w = Writer {
            buf: std::mem::take(out),
        };
        w.bytes(&[b'R', b'C', PROTOCOL_VERSION, self.kind() as u8]);
        match self {
            Packet::Hello {
                client_id,
                session_token,
            } => {
                w.u32(*client_id);
                w.u64(*session_token);
            }
            Packet::Welcome {
                slot,
                server_tick,
                tick_rate,
            } => {
                w.u8(*slot);
                w.u32(*server_tick);
                w.u16(*tick_rate);
            }
            Packet::Input {
                ack_snapshot,
                first_tick,
                inputs,
            } => {
                w.u32(*ack_snapshot);
                w.u32(*first_tick);
                w.u8(inputs.len().min(MAX_REDUNDANT_INPUTS) as u8);
                for i in inputs.iter().take(MAX_REDUNDANT_INPUTS) {
                    w.bytes(&i.to_bytes());
                }
            }
            Packet::Snapshot(s) => {
                w.u32(s.server_tick);
                w.u32(s.ack_input_tick);
                w.u8(s.cars.len().min(MAX_CARS) as u8);
                for c in s.cars.iter().take(MAX_CARS) {
                    c.write(&mut w);
                }
            }
            Packet::Ping {
                nonce,
                client_time_ms,
            } => {
                w.u32(*nonce);
                w.u32(*client_time_ms);
            }
            Packet::Pong {
                nonce,
                client_time_ms,
                server_tick,
            } => {
                w.u32(*nonce);
                w.u32(*client_time_ms);
                w.u32(*server_tick);
            }
            Packet::Disconnect { reason } => w.u8(*reason),
        }
        *out = w.buf;
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(64);
        self.encode_into(&mut v);
        v
    }

    pub fn decode(buf: &[u8]) -> Result<Packet, ProtoError> {
        if buf.len() < 4 {
            return Err(ProtoError::TooShort(buf.len()));
        }
        if buf[0] != b'R' || buf[1] != b'C' {
            return Err(ProtoError::BadHeader);
        }
        if buf[2] != PROTOCOL_VERSION {
            return Err(ProtoError::Version {
                found: buf[2],
                expected: PROTOCOL_VERSION,
            });
        }
        let kind = PacketKind::from_u8(buf[3]).ok_or(ProtoError::UnknownKind(buf[3]))?;
        let mut r = Reader::new(&buf[4..]);
        let p = match kind {
            PacketKind::Hello => Packet::Hello {
                client_id: r.u32()?,
                session_token: r.u64()?,
            },
            PacketKind::Welcome => Packet::Welcome {
                slot: r.u8()?,
                server_tick: r.u32()?,
                tick_rate: r.u16()?,
            },
            PacketKind::Input => {
                let ack_snapshot = r.u32()?;
                let first_tick = r.u32()?;
                let n = r.u8()? as usize;
                if n > MAX_REDUNDANT_INPUTS {
                    return Err(ProtoError::TooMany {
                        what: "inputs",
                        count: n,
                        limit: MAX_REDUNDANT_INPUTS,
                    });
                }
                let mut inputs = Vec::with_capacity(n);
                for index in 0..n {
                    let b = r.take(3)?;
                    let i = ControlInput::from_bytes([b[0], b[1], b[2]]);
                    i.validate()
                        .map_err(|reason| ProtoError::InvalidInput { index, reason })?;
                    inputs.push(i);
                }
                Packet::Input {
                    ack_snapshot,
                    first_tick,
                    inputs,
                }
            }
            PacketKind::Snapshot => {
                let server_tick = r.u32()?;
                let ack_input_tick = r.u32()?;
                let n = r.u8()? as usize;
                if n > MAX_CARS {
                    return Err(ProtoError::TooMany {
                        what: "cars",
                        count: n,
                        limit: MAX_CARS,
                    });
                }
                let cars = (0..n)
                    .map(|_| CarSnapshot::read(&mut r))
                    .collect::<Result<_, _>>()?;
                Packet::Snapshot(WorldSnapshot {
                    server_tick,
                    ack_input_tick,
                    cars,
                })
            }
            PacketKind::Ping => Packet::Ping {
                nonce: r.u32()?,
                client_time_ms: r.u32()?,
            },
            PacketKind::Pong => Packet::Pong {
                nonce: r.u32()?,
                client_time_ms: r.u32()?,
                server_tick: r.u32()?,
            },
            PacketKind::Disconnect => Packet::Disconnect { reason: r.u8()? },
        };
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_kinds() {
        let car = CarSnapshot {
            id: 3,
            pos: V2::from_f64(12.5, -3.25),
            heading: 1234,
            speed: Fx::from_int(20),
            lateral: Fx::from_f64(-0.5),
            nitro_frac: 40000,
            lap: 2,
            next_cp: 1,
        };
        let packets = vec![
            Packet::Hello {
                client_id: 7,
                session_token: 0xDEAD_BEEF,
            },
            Packet::Welcome {
                slot: 1,
                server_tick: 99,
                tick_rate: 60,
            },
            Packet::Input {
                ack_snapshot: 5,
                first_tick: 100,
                inputs: vec![ControlInput::new(127, -20, 1); 4],
            },
            Packet::Snapshot(WorldSnapshot {
                server_tick: 120,
                ack_input_tick: 118,
                cars: vec![car; 8],
            }),
            Packet::Ping {
                nonce: 1,
                client_time_ms: 2,
            },
            Packet::Pong {
                nonce: 1,
                client_time_ms: 2,
                server_tick: 3,
            },
            Packet::Disconnect { reason: 4 },
        ];
        let mut buf = Vec::new();
        for p in packets {
            p.encode_into(&mut buf);
            assert!(buf.len() <= MAX_DATAGRAM);
            assert_eq!(peek_kind(&buf), Some(p.kind()));
            assert_eq!(Packet::decode(&buf).unwrap(), p);
        }
    }

    #[test]
    fn rejects_forged_input() {
        let mut buf = Packet::Input {
            ack_snapshot: 0,
            first_tick: 0,
            inputs: vec![ControlInput::default()],
        }
        .encode();
        let last = buf.len() - 1;
        buf[last] = 0xFF; // unknown button bits
        assert!(matches!(
            Packet::decode(&buf),
            Err(ProtoError::InvalidInput { .. })
        ));
    }
}
