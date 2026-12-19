//! Reliable-ordered channel over a simulated lossy link: 16-bit sequence
//! numbers with ack + 32-bit ack bitfield, Jacobson/Karels RTT estimation,
//! per-message retransmit timers, fast retransmit on inferred loss and AIMD
//! congestion control. The receiver reconstructs wrapped ids, reorders and
//! verifies in-order exactly-once delivery with payload integrity.

use crate::common::{percentile, InFlight, LinkProfile, Rng, SimLink, UDP_IPV4_HEADER};
use serde::Serialize;

const MAX_MSGS_PER_PACKET: usize = 64;
const RING: usize = 1024;
const PACKET_HEADER: usize = 8; // seq u16 + ack u16 + ack_bits u32
const MSG_HEADER: usize = 4; // id u16 + len u16
const MTU_PAYLOAD: usize = 1200;
const MIN_CWND: f64 = 4.0;

#[derive(Debug, Clone)]
pub struct ReliableConfig {
    pub messages: usize,
    pub msgs_per_sec: f64,
    pub min_size: u16,
    pub max_size: u16,
    pub send_rate_hz: f64,
    pub duration_s: f64,
    pub link: LinkProfile,
    pub seed: u64,
    /// Smoothed packet-loss rate above which loss is treated as congestion
    /// (random loss below it does not shrink the window).
    pub loss_tolerance: f64,
    /// Test hook: make the receiver skip duplicate suppression.
    pub break_dedup: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReliableReport {
    pub messages: usize,
    pub delivered: usize,
    pub in_order: bool,
    pub duplicates_delivered: usize,
    pub corrupt: usize,
    pub latency_p50_ms: f64,
    pub latency_p95_ms: f64,
    pub latency_p99_ms: f64,
    pub latency_max_ms: f64,
    pub retransmissions: u64,
    pub packets_sent: u64,
    pub acks_sent: u64,
    pub overhead_ratio: f64,
    pub final_srtt_ms: f64,
    pub final_cwnd: f64,
    pub loss_events: u32,
    pub virtual_ms: f64,
}

#[derive(Clone, Copy)]
struct Msg {
    size: u16,
    enq_ms: f64,
    last_sent: f64,
    sends: u32,
    acked: bool,
}

#[derive(Clone, Copy)]
struct SentPacket {
    seq: u64,
    sent_ms: f64,
    n: u8,
    ids: [u32; MAX_MSGS_PER_PACKET],
    state: u8, // 0 empty, 1 in flight, 2 acked, 3 lost
}

#[derive(Clone, Copy)]
struct DataPkt {
    seq: u16,
    n: u8,
    ids: [u16; MAX_MSGS_PER_PACKET],
    sizes: [u16; MAX_MSGS_PER_PACKET],
}

#[derive(Clone, Copy)]
struct AckPkt {
    ack: u16,
    bits: u32,
}

/// Reconstruct a full sequence from 16 wire bits relative to a reference.
pub fn unwrap16(reference: u64, wire: u16) -> u64 {
    let diff = wire.wrapping_sub(reference as u16) as i16 as i64;
    (reference as i64 + diff).max(0) as u64
}

/// Deterministic expected size for message `id` (integrity check).
fn expected_size(seed: u64, id: usize, lo: u16, hi: u16) -> u16 {
    let mut r = Rng::new(seed ^ (id as u64).wrapping_mul(0x9E37_79B9));
    r.range(u64::from(lo), u64::from(hi)) as u16
}

pub fn run(cfg: &ReliableConfig) -> ReliableReport {
    let mut rng = Rng::new(cfg.seed);
    let size_seed = rng.next_u64();
    let mut msgs: Vec<Msg> = Vec::with_capacity(cfg.messages);
    let mut t = 0.0;
    for id in 0..cfg.messages {
        t += -(1.0 - rng.next_f64()).ln() * 1000.0 / cfg.msgs_per_sec;
        msgs.push(Msg {
            size: expected_size(size_seed, id, cfg.min_size, cfg.max_size),
            enq_ms: t,
            last_sent: f64::NEG_INFINITY,
            sends: 0,
            acked: false,
        });
    }
    let mut fwd = SimLink::new(cfg.link, rng.next_u64());
    let mut back = SimLink::new(cfg.link, rng.next_u64());
    let mut to_recv: InFlight<DataPkt> = InFlight::with_capacity(4096);
    let mut to_send: InFlight<AckPkt> = InFlight::with_capacity(4096);
    let empty = SentPacket {
        seq: 0,
        sent_ms: 0.0,
        n: 0,
        ids: [0; MAX_MSGS_PER_PACKET],
        state: 0,
    };
    let mut ring = vec![empty; RING];
    // sender state
    let mut next_seq: u64 = 0;
    // send time of the newest packet acknowledged so far (RACK-style loss detection)
    let mut newest_acked_sent = f64::NEG_INFINITY;
    let (mut srtt, mut rttvar, mut have_rtt) = (100.0f64, 50.0f64, false);
    let (mut cwnd, mut ssthresh) = (4.0f64, 64.0f64);
    let mut in_flight = 0usize;
    let mut last_cut = f64::NEG_INFINITY;
    let mut oldest_unacked = 0usize;
    let mut loss_events = 0u32;
    let mut loss_ewma = 0.0f64;
    let mut retrans = 0u64;
    let mut packets = 0u64;
    let mut wire_bytes = 0u64;
    // receiver state
    let mut recv_latest: Option<u64> = None;
    let mut recv_bits: u32 = 0;
    let mut next_deliver = 0usize;
    let mut buffered = vec![false; cfg.messages];
    let mut delivered_count = vec![0u8; cfg.messages];
    let mut latencies: Vec<f64> = Vec::with_capacity(cfg.messages);
    let (mut corrupt, mut in_order) = (0usize, true);
    let mut last_delivered: Option<usize> = None;
    let mut acks = 0u64;

    let tick_ms = 1000.0 / cfg.send_rate_hz;
    let end = cfg.duration_s * 1000.0;
    let mut now = 0.0;
    while now <= end && next_deliver < cfg.messages {
        // --- receiver: process arrivals, deliver in order, send one ack per tick
        let mut got_any = false;
        while let Some((_, p)) = to_recv.pop_ready(now) {
            got_any = true;
            let seq = unwrap16(recv_latest.unwrap_or(0), p.seq);
            match recv_latest {
                None => {
                    recv_latest = Some(seq);
                    recv_bits = 0;
                }
                Some(l) if seq > l => {
                    let shift = seq - l;
                    recv_bits = if shift >= 33 {
                        0
                    } else {
                        ((u64::from(recv_bits) << shift) | (1u64 << (shift - 1))) as u32
                    };
                    recv_latest = Some(seq);
                }
                Some(l) if seq < l && l - seq <= 32 => recv_bits |= 1 << (l - seq - 1),
                _ => {}
            }
            for k in 0..p.n as usize {
                let id = unwrap16(next_deliver as u64, p.ids[k]) as usize;
                if id >= cfg.messages {
                    corrupt += 1;
                    continue;
                }
                if p.sizes[k] != expected_size(size_seed, id, cfg.min_size, cfg.max_size) {
                    corrupt += 1;
                }
                if !cfg.break_dedup && (id < next_deliver || buffered[id]) {
                    continue; // duplicate, suppressed
                }
                if cfg.break_dedup && id < next_deliver {
                    // broken receiver re-delivers stale copies
                    delivered_count[id] = delivered_count[id].saturating_add(1);
                    if last_delivered.is_some_and(|l| id <= l) {
                        in_order = false;
                    }
                    continue;
                }
                buffered[id] = true;
            }
            while next_deliver < cfg.messages && buffered[next_deliver] {
                let id = next_deliver;
                delivered_count[id] = delivered_count[id].saturating_add(1);
                if last_delivered.is_some_and(|l| id != l + 1) {
                    in_order = false;
                }
                last_delivered = Some(id);
                latencies.push(now - msgs[id].enq_ms);
                next_deliver += 1;
            }
        }
        if got_any {
            if let Some(l) = recv_latest {
                acks += 1;
                wire_bytes += (UDP_IPV4_HEADER + PACKET_HEADER) as u64;
                if let Some(at) = back.transit(now) {
                    to_send.push(
                        at,
                        AckPkt {
                            ack: l as u16,
                            bits: recv_bits,
                        },
                    );
                }
            }
        }
        // --- sender: process acks
        while let Some((_, a)) = to_send.pop_ready(now) {
            let ack = unwrap16(next_seq, a.ack);
            for i in 0..=32u64 {
                if i > ack {
                    break;
                }
                if i > 0 && a.bits & (1 << (i - 1)) == 0 {
                    continue;
                }
                let seq = ack - i;
                let slot = &mut ring[(seq % RING as u64) as usize];
                if slot.seq != seq || slot.state == 0 || slot.state == 2 {
                    continue;
                }
                if slot.state == 1 {
                    in_flight -= 1;
                    loss_ewma *= 0.95;
                    let sample = now - slot.sent_ms;
                    if have_rtt {
                        rttvar = 0.75 * rttvar + 0.25 * (srtt - sample).abs();
                        srtt = 0.875 * srtt + 0.125 * sample;
                    } else {
                        srtt = sample;
                        rttvar = sample / 2.0;
                        have_rtt = true;
                    }
                    cwnd += if cwnd < ssthresh { 1.0 } else { 1.0 / cwnd };
                    cwnd = cwnd.min(256.0);
                }
                newest_acked_sent = newest_acked_sent.max(slot.sent_ms);
                slot.state = 2;
                for &id in &slot.ids[..slot.n as usize] {
                    msgs[id as usize].acked = true;
                }
            }
        }
        let rto = (srtt + 4.0 * rttvar).clamp(20.0, 1000.0);
        // --- loss inference (RACK-like): a later-sent packet was acked and this one
        // is older than srtt + reordering window, or 2*RTO passed without an ack
        let reo_wnd = (2.0 * rttvar).max(srtt / 4.0);
        let mut lost_now = false;
        for slot in ring.iter_mut().filter(|s| s.state == 1) {
            let overtaken = slot.sent_ms < newest_acked_sent && now - slot.sent_ms > srtt + reo_wnd;
            if overtaken || now - slot.sent_ms > 2.0 * rto {
                slot.state = 3;
                in_flight -= 1;
                lost_now = true;
                loss_ewma = loss_ewma * 0.95 + 0.05;
                for &id in &slot.ids[..slot.n as usize] {
                    msgs[id as usize].last_sent = f64::NEG_INFINITY; // fast retransmit
                }
            }
        }
        if lost_now {
            loss_events += 1;
            if loss_ewma > cfg.loss_tolerance && now - last_cut >= srtt {
                // gentler-than-TCP decrease: random wireless loss is not always congestion
                ssthresh = (cwnd * 0.7).max(MIN_CWND);
                cwnd = ssthresh;
                last_cut = now;
            }
        }
        // --- sender: build packets
        while oldest_unacked < cfg.messages && msgs[oldest_unacked].acked {
            oldest_unacked += 1;
        }
        let mut cursor = oldest_unacked;
        while (in_flight as f64) < cwnd.floor().max(1.0) {
            let mut pkt = DataPkt {
                seq: next_seq as u16,
                n: 0,
                ids: [0; MAX_MSGS_PER_PACKET],
                sizes: [0; MAX_MSGS_PER_PACKET],
            };
            let mut sent = SentPacket {
                seq: next_seq,
                sent_ms: now,
                n: 0,
                ids: [0; MAX_MSGS_PER_PACKET],
                state: 1,
            };
            let mut bytes = PACKET_HEADER;
            // stay inside the u16 id window
            while cursor < cfg.messages
                && msgs[cursor].enq_ms <= now
                && cursor < oldest_unacked + 30_000
                && (pkt.n as usize) < MAX_MSGS_PER_PACKET
            {
                let m = &mut msgs[cursor];
                let due = !m.acked && now - m.last_sent >= rto;
                if due {
                    let sz = MSG_HEADER + m.size as usize;
                    if bytes + sz > MTU_PAYLOAD {
                        break;
                    }
                    if m.sends > 0 {
                        retrans += 1;
                    }
                    m.sends += 1;
                    bytes += sz;
                    pkt.ids[pkt.n as usize] = cursor as u16;
                    pkt.sizes[pkt.n as usize] = m.size;
                    sent.ids[sent.n as usize] = cursor as u32;
                    pkt.n += 1;
                    sent.n += 1;
                    m.last_sent = now;
                }
                cursor += 1;
            }
            if pkt.n == 0 {
                break;
            }
            let slot = &mut ring[(next_seq % RING as u64) as usize];
            if slot.state == 1 {
                in_flight -= 1; // overwritten while in flight: count as lost
            }
            *slot = sent;
            next_seq += 1;
            in_flight += 1;
            packets += 1;
            wire_bytes += (bytes + UDP_IPV4_HEADER) as u64;
            if let Some(at) = fwd.transit(now) {
                to_recv.push(at, pkt);
            }
        }
        now += tick_ms;
    }
    let payload: u64 = msgs.iter().map(|m| u64::from(m.size)).sum();
    let dup_delivered = delivered_count.iter().filter(|c| **c > 1).count();
    let max = latencies.iter().copied().fold(0.0, f64::max);
    ReliableReport {
        messages: cfg.messages,
        delivered: next_deliver,
        in_order,
        duplicates_delivered: dup_delivered,
        corrupt,
        latency_p50_ms: percentile(&mut latencies, 50.0),
        latency_p95_ms: percentile(&mut latencies, 95.0),
        latency_p99_ms: percentile(&mut latencies, 99.0),
        latency_max_ms: max,
        retransmissions: retrans,
        packets_sent: packets,
        acks_sent: acks,
        overhead_ratio: wire_bytes as f64 / payload.max(1) as f64,
        final_srtt_ms: srtt,
        final_cwnd: cwnd,
        loss_events,
        virtual_ms: now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(link: &str) -> ReliableConfig {
        ReliableConfig {
            messages: 3000,
            msgs_per_sec: 300.0,
            min_size: 8,
            max_size: 200,
            send_rate_hz: 60.0,
            duration_s: 60.0,
            link: LinkProfile::parse(link).unwrap(),
            seed: 11,
            loss_tolerance: 0.25,
            break_dedup: false,
        }
    }

    #[test]
    fn delivers_everything_in_order_over_bad_link() {
        let r = run(&cfg("bad"));
        assert_eq!(r.delivered, r.messages);
        assert!(r.in_order);
        assert_eq!(r.duplicates_delivered, 0);
        assert_eq!(r.corrupt, 0);
        assert!(r.retransmissions > 0);
    }

    #[test]
    fn broken_dedup_is_caught() {
        let mut c = cfg("bad");
        c.break_dedup = true;
        let r = run(&c);
        assert!(r.duplicates_delivered > 0 || !r.in_order);
    }

    #[test]
    fn unwrap16_handles_wrap() {
        assert_eq!(unwrap16(65_530, 3), 65_539);
        assert_eq!(unwrap16(65_539, 65_534), 65_534);
        assert_eq!(unwrap16(10, 10), 10);
    }
}
