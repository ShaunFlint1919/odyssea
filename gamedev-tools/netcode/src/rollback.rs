//! Rollback netcode harness: two peers run a small deterministic fighting-
//! style sim over a simulated link using input delay, prediction and
//! rollback/resimulation; final per-frame checksums are compared.

use crate::common::{Fnv, InFlight, LinkProfile, Rng, SimLink};
use serde::Serialize;

pub const FRAME_MS: f64 = 1000.0 / 60.0;
const RING: usize = 128;
const MAX_PACKET_INPUTS: usize = 32;
const UNKNOWN: u8 = 0xFF;

/// Input bits.
pub const LEFT: u8 = 1;
pub const RIGHT: u8 = 2;
pub const UP: u8 = 4;
pub const DOWN: u8 = 8;
pub const FIRE: u8 = 16;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fighter {
    pub x: i32,
    pub y: i32,
    pub vx: i32,
    pub vy: i32,
    pub hp: i32,
    pub cooldown: i32,
}

/// Fully deterministic integer game state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GameState {
    pub frame: u32,
    pub p: [Fighter; 2],
    pub lcg: u32,
}

impl GameState {
    pub fn new() -> Self {
        let f = |x| Fighter {
            x,
            y: 0,
            vx: 0,
            vy: 0,
            hp: 100,
            cooldown: 0,
        };
        GameState {
            frame: 0,
            p: [f(-20_000), f(20_000)],
            lcg: 12345,
        }
    }

    /// Advance one frame with both players' inputs.
    pub fn step(&mut self, inputs: [u8; 2]) {
        const ACC: i32 = 120;
        const LIMIT: i32 = 50_000;
        self.lcg = self.lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        for (i, inp) in inputs.iter().enumerate() {
            let f = &mut self.p[i];
            if inp & LEFT != 0 {
                f.vx -= ACC;
            }
            if inp & RIGHT != 0 {
                f.vx += ACC;
            }
            if inp & UP != 0 {
                f.vy -= ACC;
            }
            if inp & DOWN != 0 {
                f.vy += ACC;
            }
            f.vx = f.vx * 7 / 8;
            f.vy = f.vy * 7 / 8;
            f.x = (f.x + f.vx).clamp(-LIMIT, LIMIT);
            f.y = (f.y + f.vy).clamp(-LIMIT, LIMIT);
            if f.cooldown > 0 {
                f.cooldown -= 1;
            }
        }
        for (i, inp) in inputs.iter().enumerate() {
            let j = 1 - i;
            if inp & FIRE != 0 && self.p[i].cooldown == 0 {
                self.p[i].cooldown = 20;
                let dx = i64::from(self.p[i].x - self.p[j].x);
                let dy = i64::from(self.p[i].y - self.p[j].y);
                if dx * dx + dy * dy < 30_000i64 * 30_000 {
                    let dmg = 3 + (self.lcg >> 28) as i32;
                    self.p[j].hp -= dmg;
                    // knockback away from attacker
                    self.p[j].vx += if dx < 0 { 900 } else { -900 };
                    if self.p[j].hp <= 0 {
                        self.p[j].hp = 100;
                        self.p[j].x = 0;
                    }
                }
            }
        }
        self.frame += 1;
    }

    pub fn checksum(&self) -> u64 {
        let mut h = Fnv::default();
        h.write_i64(i64::from(self.frame));
        h.write_i64(i64::from(self.lcg));
        for f in &self.p {
            for v in [f.x, f.y, f.vx, f.vy, f.hp, f.cooldown] {
                h.write_i64(i64::from(v));
            }
        }
        h.finish()
    }
}

#[derive(Debug, Clone, Copy)]
struct InputPacket {
    /// Highest contiguous remote frame the sender has received (or -1).
    ack: i64,
    start: u32,
    count: u8,
    inputs: [u8; MAX_PACKET_INPUTS],
}

struct Peer {
    id: usize,
    frame: u32,
    state: GameState,
    ring: Box<[GameState; RING]>,
    local: Vec<u8>,
    remote: Vec<u8>,
    used_remote: Vec<u8>,
    checksums: Vec<u64>,
    remote_confirmed: i64,
    remote_ack: i64,
    desync_at: Option<u32>,
    stats: PeerStats,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PeerStats {
    pub rollbacks: u32,
    pub max_depth: u32,
    pub total_depth: u64,
    pub resimulated_frames: u64,
    pub stall_ticks: u32,
    pub mispredictions: u32,
}

impl Peer {
    fn new(id: usize, frames: usize, delay: u32, desync_at: Option<u32>) -> Self {
        let cap = frames + delay as usize + 2;
        let mut local = vec![UNKNOWN; cap];
        let mut remote = vec![UNKNOWN; cap];
        // frames inside the input-delay window are neutral for both sides
        for f in 0..delay as usize {
            local[f] = 0;
            remote[f] = 0;
        }
        Peer {
            id,
            frame: 0,
            state: GameState::new(),
            ring: Box::new([GameState::new(); RING]),
            local,
            remote,
            used_remote: vec![UNKNOWN; cap],
            checksums: vec![0; frames],
            remote_confirmed: i64::from(delay) - 1,
            remote_ack: -1,
            desync_at,
            stats: PeerStats::default(),
        }
    }

    fn predict(&self, f: usize) -> u8 {
        if self.remote[f] != UNKNOWN {
            return self.remote[f];
        }
        if self.remote_confirmed >= 0 {
            self.remote[self.remote_confirmed as usize]
        } else {
            0
        }
    }

    fn sim_frame(&mut self, f: usize) {
        self.ring[f % RING] = self.state;
        let r = self.predict(f);
        self.used_remote[f] = r;
        let inputs = if self.id == 0 {
            [self.local[f], r]
        } else {
            [r, self.local[f]]
        };
        self.state.step(inputs);
        if self.desync_at == Some(f as u32) {
            // deliberate non-determinism on one peer only
            self.state.p[0].hp -= 1;
        }
        if f < self.checksums.len() {
            self.checksums[f] = self.state.checksum();
        }
    }

    fn receive(&mut self, pkt: &InputPacket) -> Option<usize> {
        self.remote_ack = self.remote_ack.max(pkt.ack);
        let mut rollback_to: Option<usize> = None;
        for k in 0..pkt.count as usize {
            let f = pkt.start as usize + k;
            if f >= self.remote.len() || self.remote[f] != UNKNOWN {
                continue;
            }
            let v = pkt.inputs[k];
            self.remote[f] = v;
            if f < self.frame as usize && self.used_remote[f] != v {
                self.stats.mispredictions += 1;
                rollback_to = Some(rollback_to.map_or(f, |r: usize| r.min(f)));
            }
        }
        while ((self.remote_confirmed + 1) as usize) < self.remote.len()
            && self.remote[(self.remote_confirmed + 1) as usize] != UNKNOWN
        {
            self.remote_confirmed += 1;
        }
        rollback_to
    }

    fn rollback(&mut self, to: usize) {
        let depth = self.frame as usize - to;
        self.stats.rollbacks += 1;
        self.stats.total_depth += depth as u64;
        self.stats.max_depth = self.stats.max_depth.max(depth as u32);
        self.state = self.ring[to % RING];
        for f in to..self.frame as usize {
            self.sim_frame(f);
            self.stats.resimulated_frames += 1;
        }
    }

    /// Build a packet carrying local inputs in `[ack+1, known_end)`.
    fn make_packet(&self, known_end: usize) -> InputPacket {
        let start = (self.remote_ack + 1).max(0) as usize;
        let count = known_end.saturating_sub(start).min(MAX_PACKET_INPUTS);
        let mut inputs = [0u8; MAX_PACKET_INPUTS];
        inputs[..count].copy_from_slice(&self.local[start..start + count]);
        InputPacket {
            ack: self.remote_confirmed,
            start: start as u32,
            count: count as u8,
            inputs,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RollbackConfig {
    pub frames: u32,
    pub input_delay: u32,
    pub max_prediction: u32,
    pub link: LinkProfile,
    pub seed: u64,
    pub inject_desync: Option<u32>,
    /// Probability per frame that a player changes its held input.
    pub input_change: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RollbackReport {
    pub frames: u32,
    pub ticks: u64,
    pub virtual_ms: f64,
    pub peers: [PeerStats; 2],
    pub rollback_rate: f64,
    pub avg_depth: f64,
    pub final_checksum: [String; 2],
    pub first_desync_frame: Option<u32>,
    pub completed: bool,
}

fn gen_inputs(rng: &mut Rng, n: usize, change: f64) -> Vec<u8> {
    let mut v = Vec::with_capacity(n);
    let mut cur = 0u8;
    for _ in 0..n {
        if rng.chance(change) {
            cur = (rng.next_u64() & 0x1F) as u8;
            if cur & (LEFT | RIGHT) == LEFT | RIGHT {
                cur &= !RIGHT;
            }
        }
        v.push(cur);
    }
    v
}

pub fn run(cfg: &RollbackConfig) -> RollbackReport {
    let frames = cfg.frames as usize;
    let delay = cfg.input_delay;
    let mut rng = Rng::new(cfg.seed);
    let scripts = [
        gen_inputs(&mut rng.fork(1), frames, cfg.input_change),
        gen_inputs(&mut rng.fork(2), frames, cfg.input_change),
    ];
    let mut peers = [
        Peer::new(0, frames, delay, None),
        Peer::new(1, frames, delay, cfg.inject_desync),
    ];
    let mut links = [
        SimLink::new(cfg.link, rng.next_u64()),
        SimLink::new(cfg.link, rng.next_u64()),
    ];
    // queue[i] holds packets travelling *to* peer i
    let mut queues: [InFlight<InputPacket>; 2] =
        [InFlight::with_capacity(256), InFlight::with_capacity(256)];
    let max_ticks = (frames as u64 + 600) * 20;
    let mut tick = 0u64;
    let mut completed = false;
    while tick < max_ticks {
        let now = tick as f64 * FRAME_MS;
        for i in 0..2 {
            let mut rb: Option<usize> = None;
            while let Some((_, pkt)) = queues[i].pop_ready(now) {
                if let Some(f) = peers[i].receive(&pkt) {
                    rb = Some(rb.map_or(f, |r| r.min(f)));
                }
            }
            if let Some(f) = rb {
                peers[i].rollback(f);
            }
        }
        let done = peers
            .iter()
            .all(|p| p.frame as usize >= frames && p.remote_confirmed + 1 >= frames as i64);
        if done {
            completed = true;
            break;
        }
        for i in 0..2 {
            let p = &mut peers[i];
            if (p.frame as usize) < frames {
                let ahead = i64::from(p.frame) - p.remote_confirmed;
                if ahead > i64::from(cfg.max_prediction) {
                    p.stats.stall_ticks += 1;
                } else {
                    let f = p.frame as usize;
                    let sched = f + delay as usize;
                    if sched < p.local.len() {
                        p.local[sched] = scripts[i].get(f).copied().unwrap_or(0);
                    }
                    p.sim_frame(f);
                    p.frame += 1;
                }
            }
            let known_end = (p.frame as usize + delay as usize).min(frames);
            let pkt = p.make_packet(known_end);
            if let Some(at) = links[i].transit(now) {
                queues[1 - i].push(at, pkt);
            }
        }
        tick += 1;
    }
    let first_desync_frame = (0..frames)
        .find(|&f| peers[0].checksums[f] != peers[1].checksums[f])
        .map(|f| f as u32);
    let total_rb = peers[0].stats.rollbacks + peers[1].stats.rollbacks;
    let total_depth = peers[0].stats.total_depth + peers[1].stats.total_depth;
    RollbackReport {
        frames: cfg.frames,
        ticks: tick,
        virtual_ms: tick as f64 * FRAME_MS,
        rollback_rate: f64::from(total_rb) / (2.0 * frames.max(1) as f64),
        avg_depth: if total_rb > 0 {
            total_depth as f64 / f64::from(total_rb)
        } else {
            0.0
        },
        final_checksum: [
            format!("{:016x}", peers[0].state.checksum()),
            format!("{:016x}", peers[1].state.checksum()),
        ],
        peers: [peers[0].stats.clone(), peers[1].stats.clone()],
        first_desync_frame,
        completed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(link: &str) -> RollbackConfig {
        RollbackConfig {
            frames: 600,
            input_delay: 2,
            max_prediction: 8,
            link: LinkProfile::parse(link).unwrap(),
            seed: 42,
            inject_desync: None,
            input_change: 0.1,
        }
    }

    #[test]
    fn peers_converge_over_lossy_link() {
        let r = run(&cfg("wifi"));
        assert!(r.completed);
        assert_eq!(r.first_desync_frame, None);
        assert_eq!(r.final_checksum[0], r.final_checksum[1]);
        assert!(
            r.peers[0].rollbacks > 0,
            "wifi latency should force rollbacks"
        );
    }

    #[test]
    fn injected_desync_is_detected_at_frame() {
        let mut c = cfg("good");
        c.inject_desync = Some(150);
        let r = run(&c);
        assert_eq!(r.first_desync_frame, Some(150));
    }

    #[test]
    fn lan_with_delay_needs_no_rollback() {
        let r = run(&cfg("lan"));
        assert_eq!(r.peers[0].rollbacks + r.peers[1].rollbacks, 0);
        assert!(r.completed);
    }

    #[test]
    fn step_is_deterministic() {
        let mut a = GameState::new();
        let mut b = GameState::new();
        for i in 0..500u32 {
            let inp = [(i % 32) as u8, ((i * 7) % 32) as u8];
            a.step(inp);
            b.step(inp);
        }
        assert_eq!(a.checksum(), b.checksum());
    }
}
