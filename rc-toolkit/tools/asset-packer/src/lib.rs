//! Asset packer: textures → `.rctx`, OBJ meshes → `.rcmesh`, everything else
//! → deflated `.rcdat`; optionally concatenated into one `.rcpak` bundle.
//!
//! * Parallel (`rayon`) over files, bounded by `--jobs`.
//! * Incremental: a manifest stores the BLAKE3 of each source plus a hash of
//!   the settings that affect its kind; unchanged files are skipped.
//! * Streaming hashing and bundle writing (64 KiB chunks), atomic writes.

pub mod mesh;
pub mod texture;

use anyhow::{Context, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Bump when output formats or processing change: invalidates every entry.
pub const PACKER_VERSION: &str = "rc-asset-packer/1";
const CHUNK: usize = 64 * 1024;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub input: PathBuf,
    pub output: PathBuf,
    pub manifest: Option<PathBuf>,
    pub bundle: Option<PathBuf>,
    pub jobs: usize,
    pub texture: TextureSettings,
    pub mesh: MeshSettings,
    /// Glob-free extension lists keep config simple and fast.
    pub ignore_extensions: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            input: "assets".into(),
            output: "out/packed".into(),
            manifest: None,
            bundle: None,
            jobs: 0,
            texture: TextureSettings::default(),
            mesh: MeshSettings::default(),
            ignore_extensions: vec!["md".into(), "tmp".into(), "psd".into()],
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct TextureSettings {
    /// Largest output dimension; images are resized to power-of-two ≤ this.
    pub max_size: u32,
    pub mips: bool,
    /// Store RGB instead of RGBA when every pixel is fully opaque.
    pub strip_opaque_alpha: bool,
    pub compression_level: u32,
}

impl Default for TextureSettings {
    fn default() -> Self {
        TextureSettings {
            max_size: 1024,
            mips: true,
            strip_opaque_alpha: true,
            compression_level: 6,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct MeshSettings {
    /// Quantize positions to u16 within the mesh AABB.
    pub quantize: bool,
}

impl Default for MeshSettings {
    fn default() -> Self {
        MeshSettings { quantize: true }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    Texture,
    Mesh,
    Data,
}

impl AssetKind {
    pub fn classify(path: &Path) -> AssetKind {
        match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("png" | "jpg" | "jpeg" | "tga" | "bmp") => AssetKind::Texture,
            Some("obj") => AssetKind::Mesh,
            _ => AssetKind::Data,
        }
    }
    pub fn out_ext(self) -> &'static str {
        match self {
            AssetKind::Texture => "rctx",
            AssetKind::Mesh => "rcmesh",
            AssetKind::Data => "rcdat",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Manifest {
    pub packer_version: String,
    pub entries: BTreeMap<String, ManifestEntry>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ManifestEntry {
    pub kind: AssetKind,
    pub source_hash: String,
    pub settings_hash: String,
    pub output: String,
    pub stats: Stats,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
pub struct Stats {
    pub source_bytes: u64,
    pub output_bytes: u64,
    /// Estimated runtime memory before/after (decoded RGBA, naive vertex layout...).
    pub mem_before: u64,
    pub mem_after: u64,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case", tag = "status", content = "detail")]
pub enum Status {
    Processed,
    Skipped,
    Failed(String),
}

#[derive(Serialize, Clone, Debug)]
pub struct JobResult {
    pub path: String,
    pub kind: AssetKind,
    pub status: Status,
    pub stats: Stats,
    pub millis: u64,
    #[serde(skip)]
    entry: Option<ManifestEntry>,
}

#[derive(Serialize, Debug, Default)]
pub struct Report {
    pub results: Vec<JobResult>,
    pub removed: Vec<String>,
    pub bundle: Option<(PathBuf, u64)>,
    pub elapsed_ms: u64,
}

#[derive(Serialize, Default, Clone, Copy, Debug)]
pub struct KindTotals {
    pub files: usize,
    pub processed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub stats: Stats,
}

impl Report {
    pub fn totals(&self) -> BTreeMap<AssetKind, KindTotals> {
        let mut m: BTreeMap<AssetKind, KindTotals> = BTreeMap::new();
        for r in &self.results {
            let t = m.entry(r.kind).or_default();
            t.files += 1;
            match r.status {
                Status::Processed => t.processed += 1,
                Status::Skipped => t.skipped += 1,
                Status::Failed(_) => t.failed += 1,
            }
            t.stats.source_bytes += r.stats.source_bytes;
            t.stats.output_bytes += r.stats.output_bytes;
            t.stats.mem_before += r.stats.mem_before;
            t.stats.mem_after += r.stats.mem_after;
        }
        m
    }
    pub fn failures(&self) -> usize {
        self.results
            .iter()
            .filter(|r| matches!(r.status, Status::Failed(_)))
            .count()
    }
}

pub fn hash_file(path: &Path) -> Result<(String, u64)> {
    let mut f = BufReader::with_capacity(CHUNK, File::open(path)?);
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        h.update(&buf[..n]);
    }
    Ok((h.finalize().to_hex().to_string(), total))
}

fn settings_hash(cfg: &Config, kind: AssetKind) -> String {
    let s = match kind {
        AssetKind::Texture => serde_json::to_string(&cfg.texture),
        AssetKind::Mesh => serde_json::to_string(&cfg.mesh),
        AssetKind::Data => Ok(String::new()),
    }
    .unwrap_or_default();
    let mut h = blake3::Hasher::new();
    h.update(PACKER_VERSION.as_bytes());
    h.update(s.as_bytes());
    h.finalize().to_hex()[..16].to_string()
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("")
    ));
    std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn deflate(data: &[u8], level: u32) -> Vec<u8> {
    let mut e = flate2::write::DeflateEncoder::new(
        Vec::with_capacity(data.len() / 2),
        flate2::Compression::new(level),
    );
    e.write_all(data).expect("vec write");
    e.finish().expect("vec write")
}

fn process_data(src: &Path) -> Result<(Vec<u8>, Stats)> {
    let raw = std::fs::read(src)?;
    let mut w = rc_core::binio::Writer::header(b"RCDT", 1);
    w.u32(raw.len() as u32);
    w.bytes(&deflate(&raw, 9));
    let out = w.finish_with_crc();
    let s = Stats {
        source_bytes: raw.len() as u64,
        output_bytes: out.len() as u64,
        mem_before: raw.len() as u64,
        mem_after: raw.len() as u64,
    };
    Ok((out, s))
}

struct Job {
    rel: String,
    abs: PathBuf,
    kind: AssetKind,
}

fn discover(cfg: &Config) -> Result<Vec<Job>> {
    let mut jobs = Vec::new();
    for e in walkdir::WalkDir::new(&cfg.input).sort_by_file_name() {
        let e = e.with_context(|| format!("scanning {}", cfg.input.display()))?;
        if !e.file_type().is_file() {
            continue;
        }
        let ext = e
            .path()
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if cfg
            .ignore_extensions
            .iter()
            .any(|i| i.eq_ignore_ascii_case(&ext))
        {
            continue;
        }
        let rel = e
            .path()
            .strip_prefix(&cfg.input)?
            .to_string_lossy()
            .replace('\\', "/");
        jobs.push(Job {
            kind: AssetKind::classify(e.path()),
            rel,
            abs: e.path().to_path_buf(),
        });
    }
    Ok(jobs)
}

fn output_rel(rel: &str, kind: AssetKind) -> String {
    let p = Path::new(rel);
    p.with_extension(kind.out_ext())
        .to_string_lossy()
        .replace('\\', "/")
}

fn run_job(
    job: &Job,
    cfg: &Config,
    prev: Option<&ManifestEntry>,
    force: bool,
    dry_run: bool,
) -> JobResult {
    let started = Instant::now();
    let fail = |msg: String| JobResult {
        path: job.rel.clone(),
        kind: job.kind,
        status: Status::Failed(msg),
        stats: Stats::default(),
        millis: started.elapsed().as_millis() as u64,
        entry: None,
    };
    let (source_hash, _) = match hash_file(&job.abs) {
        Ok(h) => h,
        Err(e) => return fail(format!("hash: {e:#}")),
    };
    let settings = settings_hash(cfg, job.kind);
    let out_rel = output_rel(&job.rel, job.kind);
    let out_abs = cfg.output.join(&out_rel);
    if let Some(p) = prev {
        if !force && p.source_hash == source_hash && p.settings_hash == settings && out_abs.exists()
        {
            return JobResult {
                path: job.rel.clone(),
                kind: job.kind,
                status: Status::Skipped,
                stats: p.stats,
                millis: started.elapsed().as_millis() as u64,
                entry: Some(p.clone()),
            };
        }
    }
    let result = match job.kind {
        AssetKind::Texture => texture::process(&job.abs, &cfg.texture),
        AssetKind::Mesh => mesh::process(&job.abs, &cfg.mesh),
        AssetKind::Data => process_data(&job.abs),
    };
    match result {
        Err(e) => fail(format!("{e:#}")),
        Ok((bytes, stats)) => {
            if !dry_run {
                if let Err(e) = write_atomic(&out_abs, &bytes) {
                    return fail(format!("{e:#}"));
                }
            }
            JobResult {
                path: job.rel.clone(),
                kind: job.kind,
                status: Status::Processed,
                stats,
                millis: started.elapsed().as_millis() as u64,
                entry: Some(ManifestEntry {
                    kind: job.kind,
                    source_hash,
                    settings_hash: settings,
                    output: out_rel,
                    stats,
                }),
            }
        }
    }
}

pub fn load_manifest(path: &Path) -> Manifest {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Manifest>(&t).ok())
        .filter(|m| m.packer_version == PACKER_VERSION)
        .unwrap_or_default()
}

pub fn manifest_path(cfg: &Config) -> PathBuf {
    cfg.manifest
        .clone()
        .unwrap_or_else(|| cfg.output.join("manifest.json"))
}

/// Runs the whole pack. Returns the report; failures are reported, not fatal.
pub fn pack(cfg: &Config, force: bool, dry_run: bool) -> Result<Report> {
    let started = Instant::now();
    let jobs = discover(cfg)?;
    let mpath = manifest_path(cfg);
    let manifest = load_manifest(&mpath);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(cfg.jobs)
        .build()?;
    let results: Vec<JobResult> = pool.install(|| {
        jobs.par_iter()
            .map(|j| run_job(j, cfg, manifest.entries.get(&j.rel), force, dry_run))
            .collect()
    });

    let mut next = Manifest {
        packer_version: PACKER_VERSION.into(),
        entries: BTreeMap::new(),
    };
    for r in &results {
        if let Some(e) = &r.entry {
            next.entries.insert(r.path.clone(), e.clone());
        }
    }
    let removed: Vec<String> = manifest
        .entries
        .keys()
        .filter(|k| !next.entries.contains_key(*k))
        .cloned()
        .collect();
    let mut report = Report {
        results,
        removed,
        bundle: None,
        elapsed_ms: 0,
    };
    if !dry_run {
        for r in &report.removed {
            if let Some(e) = manifest.entries.get(r) {
                let _ = std::fs::remove_file(cfg.output.join(&e.output));
            }
        }
        write_atomic(&mpath, serde_json::to_string_pretty(&next)?.as_bytes())?;
        if let Some(b) = &cfg.bundle {
            let size = write_bundle(b, &cfg.output, &next)?;
            report.bundle = Some((b.clone(), size));
        }
    }
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

/// `.rcpak`: `RCPK | v1 | count | TOC(name, kind, offset u64, len u64, blake3[32]) | blobs | crc32(TOC)`.
/// Blobs are streamed from disk, so memory stays flat for large bundles.
pub fn write_bundle(path: &Path, out_dir: &Path, m: &Manifest) -> Result<u64> {
    let mut toc = rc_core::binio::Writer::header(b"RCPK", 1);
    let entries: Vec<(&String, &ManifestEntry)> = m.entries.iter().collect();
    toc.u32(entries.len() as u32);
    // TOC size must be known to compute offsets: name strings + fixed fields.
    let toc_len: u64 = 4
        + 2
        + 4
        + entries
            .iter()
            .map(|(_, e)| 2 + e.output.len() as u64 + 1 + 8 + 8 + 32)
            .sum::<u64>()
        + 4;
    let mut offset = toc_len;
    let mut files = Vec::with_capacity(entries.len());
    for (_, e) in &entries {
        let p = out_dir.join(&e.output);
        let (hash, len) = hash_file(&p).with_context(|| format!("bundling {}", p.display()))?;
        toc.str(&e.output);
        toc.u8(e.kind as u8);
        toc.u64(offset);
        toc.u64(len);
        let mut hb = [0u8; 32];
        for (i, b) in hb.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hash[i * 2..i * 2 + 2], 16)?;
        }
        toc.bytes(&hb);
        offset += len;
        files.push(p);
    }
    let toc_bytes = toc.finish_with_crc();
    debug_assert_eq!(toc_bytes.len() as u64, toc_len);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("rcpak.tmp");
    let mut w = BufWriter::with_capacity(CHUNK, File::create(&tmp)?);
    w.write_all(&toc_bytes)?;
    for p in files {
        let mut r = BufReader::with_capacity(CHUNK, File::open(&p)?);
        std::io::copy(&mut r, &mut w)?;
    }
    w.flush()?;
    drop(w);
    std::fs::rename(&tmp, path)?;
    Ok(offset)
}

pub fn human_bytes(b: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

pub fn pct_change(before: u64, after: u64) -> String {
    if before == 0 {
        return "—".into();
    }
    format!(
        "{:+.1}%",
        (after as f64 - before as f64) / before as f64 * 100.0
    )
}
