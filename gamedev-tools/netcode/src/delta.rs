//! Snapshot delta-compression bench: entity schemas from TOML, quantization,
//! baseline-relative delta encoding with bit packing, and a decode round-trip
//! check. Baselines follow simulated acks so loss widens the deltas.

use crate::common::{
    bits_for, BitReader, BitWriter, LinkProfile, NetError, Result, Rng, SimLink, UDP_IPV4_HEADER,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Float,
    Int,
    Bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FieldSpec {
    pub name: String,
    pub kind: FieldKind,
    #[serde(default)]
    pub min: f64,
    #[serde(default = "one")]
    pub max: f64,
    /// Quantization step for floats (ignored otherwise).
    #[serde(default = "one")]
    pub precision: f64,
    /// Per-tick random-walk step (floats) as a fraction of the range.
    #[serde(default)]
    pub drift: f64,
    /// Probability per tick the value changes (ints/bools; floats move when drift > 0
    /// and this chance passes).
    #[serde(default = "one")]
    pub change_prob: f64,
}

fn one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Schema {
    pub tick_rate: f64,
    pub entities: usize,
    pub ticks: usize,
    pub budget_kbps: f64,
    #[serde(default = "default_proto_header")]
    pub packet_header_bytes: usize,
    pub fields: Vec<FieldSpec>,
}

fn default_proto_header() -> usize {
    8
}

impl Schema {
    pub fn validate(&self) -> Result<()> {
        if self.fields.is_empty() || self.entities == 0 || self.ticks == 0 || self.tick_rate <= 0.0
        {
            return Err(NetError::Invalid(
                "schema needs fields, entities > 0, ticks > 0, tick_rate > 0".into(),
            ));
        }
        for f in &self.fields {
            if f.max <= f.min && f.kind != FieldKind::Bool {
                return Err(NetError::Invalid(format!("field {}: max <= min", f.name)));
            }
            if f.kind == FieldKind::Float && f.precision <= 0.0 {
                return Err(NetError::Invalid(format!(
                    "field {}: precision <= 0",
                    f.name
                )));
            }
        }
        Ok(())
    }
}

/// Quantizer derived from a field spec.
#[derive(Debug, Clone, Copy)]
struct Quant {
    kind: FieldKind,
    min: f64,
    step: f64,
    max_q: u64,
    bits: u32,
}

impl Quant {
    fn new(f: &FieldSpec) -> Quant {
        let (step, max_q) = match f.kind {
            FieldKind::Float => (f.precision, ((f.max - f.min) / f.precision).ceil() as u64),
            FieldKind::Int => (1.0, (f.max - f.min).round() as u64),
            FieldKind::Bool => (1.0, 1),
        };
        Quant {
            kind: f.kind,
            min: f.min,
            step,
            max_q,
            bits: bits_for(max_q),
        }
    }
    fn quantize(&self, v: f64) -> u64 {
        (((v - self.min) / self.step).round().max(0.0) as u64).min(self.max_q)
    }
    fn dequantize(&self, q: u64) -> f64 {
        self.min + q as f64 * self.step
    }
}

/// Size classes for zig-zag encoded deltas: 2-bit tag + payload bits.
const DELTA_CLASSES: [u32; 3] = [4, 8, 12];

fn zigzag(d: i64) -> u64 {
    ((d << 1) ^ (d >> 63)) as u64
}
fn unzigzag(z: u64) -> i64 {
    ((z >> 1) as i64) ^ -((z & 1) as i64)
}

fn write_field(w: &mut BitWriter, q: &Quant, base: u64, cur: u64) {
    if q.kind == FieldKind::Bool || q.bits <= 4 {
        w.write(cur, q.bits);
        return;
    }
    let z = zigzag(cur as i64 - base as i64);
    for (tag, &bits) in DELTA_CLASSES.iter().enumerate() {
        if bits < q.bits && z < (1u64 << bits) {
            w.write(tag as u64, 2);
            w.write(z, bits);
            return;
        }
    }
    w.write(3, 2);
    w.write(cur, q.bits);
}

fn read_field(r: &mut BitReader, q: &Quant, base: u64) -> Result<u64> {
    if q.kind == FieldKind::Bool || q.bits <= 4 {
        return r.read(q.bits);
    }
    let tag = r.read(2)? as usize;
    if tag < DELTA_CLASSES.len() {
        let z = r.read(DELTA_CLASSES[tag])?;
        let v = base as i64 + unzigzag(z);
        if v < 0 || v as u64 > q.max_q {
            return Err(NetError::Invalid(format!(
                "decoded delta out of range: {v}"
            )));
        }
        Ok(v as u64)
    } else {
        r.read(q.bits)
    }
}

/// Encode `cur` relative to `base` (both entity-major quantized arrays).
fn encode(w: &mut BitWriter, quants: &[Quant], base: &[u64], cur: &[u64]) {
    let nf = quants.len();
    for (e, row) in cur.chunks_exact(nf).enumerate() {
        let brow = &base[e * nf..(e + 1) * nf];
        let changed = row != brow;
        w.write_bool(changed);
        if !changed {
            continue;
        }
        for (i, q) in quants.iter().enumerate() {
            let fc = row[i] != brow[i];
            w.write_bool(fc);
            if fc {
                write_field(w, q, brow[i], row[i]);
            }
        }
    }
}

fn decode(r: &mut BitReader, quants: &[Quant], base: &[u64], out: &mut [u64]) -> Result<()> {
    let nf = quants.len();
    for (e, row) in out.chunks_exact_mut(nf).enumerate() {
        let brow = &base[e * nf..(e + 1) * nf];
        row.copy_from_slice(brow);
        if !r.read_bool()? {
            continue;
        }
        for (i, q) in quants.iter().enumerate() {
            if r.read_bool()? {
                row[i] = read_field(r, q, brow[i])?;
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct FieldReport {
    pub name: String,
    pub bits_full: u32,
    pub max_quant_error: f64,
    pub mean_quant_error: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeltaReport {
    pub entities: usize,
    pub ticks: usize,
    pub full_bits_per_entity: u32,
    pub delta_bits_per_entity_tick: f64,
    pub compression_ratio: f64,
    pub full_kbps: f64,
    pub delta_kbps: f64,
    pub peak_packet_bytes: usize,
    pub budget_kbps: f64,
    pub avg_baseline_age: f64,
    pub decode_mismatches: usize,
    pub fields: Vec<FieldReport>,
    pub pass: bool,
}

const BASE_RING: usize = 64;

pub fn run(schema: &Schema, link: LinkProfile, seed: u64) -> Result<DeltaReport> {
    schema.validate()?;
    let quants: Vec<Quant> = schema.fields.iter().map(Quant::new).collect();
    let nf = quants.len();
    let n = schema.entities * nf;
    let mut rng = Rng::new(seed);
    let mut values = vec![0.0f64; n];
    for e in 0..schema.entities {
        for (i, f) in schema.fields.iter().enumerate() {
            values[e * nf + i] = match f.kind {
                FieldKind::Bool => (rng.next_u64() & 1) as f64,
                FieldKind::Int => rng.range(f.min as u64, f.max as u64) as f64,
                FieldKind::Float => rng.uniform(f.min, f.max),
            };
        }
    }
    let full_bits: u32 = quants.iter().map(|q| q.bits).sum();
    // ring of quantized snapshots; slot 0 doubles as the zero baseline
    let mut ring = vec![0u64; BASE_RING * n];
    let zero = vec![0u64; n];
    let mut decoded = vec![0u64; n];
    let mut cur = vec![0u64; n];
    let mut writer = BitWriter::with_capacity(n * 8 + 16);
    let mut link_up = SimLink::new(link, rng.next_u64());
    let mut link_down = SimLink::new(link, rng.next_u64());
    let tick_ms = 1000.0 / schema.tick_rate;
    // client state: newest snapshot tick received; server: newest acked tick + arrival time
    let mut acks_in_flight: Vec<(f64, usize)> = Vec::with_capacity(BASE_RING * 4);
    let mut acked: Option<usize> = None;
    let mut client_latest: Option<usize> = None;
    let mut snaps_in_flight: Vec<(f64, usize)> = Vec::with_capacity(BASE_RING * 4);
    let mut err_max = vec![0.0f64; nf];
    let mut err_sum = vec![0.0f64; nf];
    let mut total_bits = 0usize;
    let mut total_wire_bytes = 0usize;
    let mut peak = 0usize;
    let mut mismatches = 0usize;
    let mut age_sum = 0usize;
    for tick in 0..schema.ticks {
        let now = tick as f64 * tick_ms;
        // network: deliver snapshots to the client, acks to the server
        let mut k = 0;
        while k < snaps_in_flight.len() {
            if snaps_in_flight[k].0 <= now {
                let t = snaps_in_flight.swap_remove(k).1;
                client_latest = Some(client_latest.map_or(t, |c| c.max(t)));
                if let Some(at) = link_up.transit(now) {
                    acks_in_flight.push((at, t));
                }
            } else {
                k += 1;
            }
        }
        let mut k = 0;
        while k < acks_in_flight.len() {
            if acks_in_flight[k].0 <= now {
                let t = acks_in_flight.swap_remove(k).1;
                acked = Some(acked.map_or(t, |a| a.max(t)));
            } else {
                k += 1;
            }
        }
        // evolve the world
        for e in 0..schema.entities {
            for (i, f) in schema.fields.iter().enumerate() {
                if !rng.chance(f.change_prob) {
                    continue;
                }
                let v = &mut values[e * nf + i];
                match f.kind {
                    FieldKind::Bool => *v = 1.0 - *v,
                    FieldKind::Int => *v = rng.range(f.min as u64, f.max as u64) as f64,
                    FieldKind::Float => {
                        let step = (f.max - f.min) * f.drift;
                        *v = (*v + rng.uniform(-step, step)).clamp(f.min, f.max);
                    }
                }
            }
        }
        for (vrow, crow) in values.chunks_exact(nf).zip(cur.chunks_exact_mut(nf)) {
            let fields = vrow.iter().zip(crow).zip(&quants);
            for (((v, c), qz), (emax, esum)) in fields.zip(err_max.iter_mut().zip(&mut err_sum)) {
                let q = qz.quantize(*v);
                *c = q;
                let err = (qz.dequantize(q) - v).abs();
                *emax = emax.max(err);
                *esum += err;
            }
        }
        // baseline = newest acked snapshot still in the ring
        let base: &[u64] = match acked {
            Some(a) if tick - a < BASE_RING => {
                age_sum += tick - a;
                &ring[(a % BASE_RING) * n..(a % BASE_RING + 1) * n]
            }
            _ => {
                age_sum += tick.min(BASE_RING);
                &zero
            }
        };
        writer.clear();
        encode(&mut writer, &quants, base, &cur);
        let mut reader = BitReader::new(writer.bytes(), writer.bit_len());
        match decode(&mut reader, &quants, base, &mut decoded) {
            Ok(()) if decoded == cur => {}
            _ => mismatches += 1,
        }
        let bytes = writer.bytes().len() + schema.packet_header_bytes;
        total_bits += writer.bit_len();
        total_wire_bytes += bytes + UDP_IPV4_HEADER;
        peak = peak.max(bytes);
        let slot = tick % BASE_RING;
        ring[slot * n..(slot + 1) * n].copy_from_slice(&cur);
        if let Some(at) = link_down.transit(now) {
            snaps_in_flight.push((at, tick));
        }
    }
    let ticks = schema.ticks as f64;
    let secs = ticks / schema.tick_rate;
    let per_packet_overhead = (schema.packet_header_bytes + UDP_IPV4_HEADER) as f64 * 8.0;
    let full_kbps = (f64::from(full_bits) * schema.entities as f64 + per_packet_overhead)
        * schema.tick_rate
        / 1000.0;
    let delta_kbps = total_wire_bytes as f64 * 8.0 / secs / 1000.0;
    let delta_bpe = total_bits as f64 / (ticks * schema.entities as f64);
    let fields = schema
        .fields
        .iter()
        .enumerate()
        .map(|(i, f)| FieldReport {
            name: f.name.clone(),
            bits_full: quants[i].bits,
            max_quant_error: err_max[i],
            mean_quant_error: err_sum[i] / (ticks * schema.entities as f64),
        })
        .collect::<Vec<_>>();
    let quant_ok = fields
        .iter()
        .zip(&quants)
        .all(|(f, q)| f.max_quant_error <= q.step / 2.0 + 1e-9);
    Ok(DeltaReport {
        entities: schema.entities,
        ticks: schema.ticks,
        full_bits_per_entity: full_bits,
        delta_bits_per_entity_tick: delta_bpe,
        compression_ratio: f64::from(full_bits) / delta_bpe.max(1e-9),
        full_kbps,
        delta_kbps,
        peak_packet_bytes: peak,
        budget_kbps: schema.budget_kbps,
        avg_baseline_age: age_sum as f64 / ticks,
        decode_mismatches: mismatches,
        pass: delta_kbps <= schema.budget_kbps && mismatches == 0 && quant_ok,
        fields,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema(budget: f64) -> Schema {
        toml::from_str(&format!(
            r#"
tick_rate = 20
entities = 32
ticks = 200
budget_kbps = {budget}
[[fields]]
name = "x"
kind = "float"
min = -512
max = 512
precision = 0.05
drift = 0.002
change_prob = 0.6
[[fields]]
name = "hp"
kind = "int"
min = 0
max = 100
change_prob = 0.02
[[fields]]
name = "crouch"
kind = "bool"
change_prob = 0.01
"#
        ))
        .unwrap()
    }

    #[test]
    fn delta_beats_full_and_roundtrips() {
        let r = run(&schema(1000.0), LinkProfile::parse("good").unwrap(), 1).unwrap();
        assert_eq!(r.decode_mismatches, 0);
        assert!(r.delta_bits_per_entity_tick < f64::from(r.full_bits_per_entity));
        assert!(r.pass);
        assert!(r.fields[0].max_quant_error <= 0.025 + 1e-9);
    }

    #[test]
    fn tight_budget_fails() {
        let r = run(&schema(1.0), LinkProfile::parse("good").unwrap(), 1).unwrap();
        assert!(!r.pass);
    }

    #[test]
    fn zigzag_roundtrip_and_field_coding() {
        for d in [-5i64, 0, 7, -1000, 123_456] {
            assert_eq!(unzigzag(zigzag(d)), d);
        }
        let q = Quant::new(&FieldSpec {
            name: "v".into(),
            kind: FieldKind::Float,
            min: 0.0,
            max: 100.0,
            precision: 0.01,
            drift: 0.0,
            change_prob: 1.0,
        });
        let mut w = BitWriter::default();
        write_field(&mut w, &q, 5000, 5003);
        write_field(&mut w, &q, 0, 9999);
        let mut r = BitReader::new(w.bytes(), w.bit_len());
        assert_eq!(read_field(&mut r, &q, 5000).unwrap(), 5003);
        assert_eq!(read_field(&mut r, &q, 0).unwrap(), 9999);
        assert_eq!(w.bit_len(), 2 + 4 + 2 + 14);
    }
}
