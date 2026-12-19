//! Asset integrity manifests: parallel SHA-256 of every file under a game
//! data directory, a domain-separated Merkle root over (path, size, hash)
//! leaves, and an HMAC-SHA256 signature over the canonical manifest. Verify
//! mode reports modified, missing and extra files.

use crate::common::{ct_eq, hex, hmac_sha256, sha256, unhex, Result, SecError, Sha256};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub root: String,
    pub files: Vec<FileEntry>,
    pub key_id: String,
    pub mac: String,
}

pub const FORMAT: &str = "gdt-integrity-1";

/// Recursively list regular files (symlinks are not followed), sorted by
/// '/'-separated relative path.
pub fn list_files(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let rd = std::fs::read_dir(&d).map_err(|source| SecError::Io {
            path: d.display().to_string(),
            source,
        })?;
        for e in rd {
            let e = e.map_err(|source| SecError::Io {
                path: d.display().to_string(),
                source,
            })?;
            let ft = e.file_type().map_err(|source| SecError::Io {
                path: e.path().display().to_string(),
                source,
            })?;
            let p = e.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                let rel = p
                    .strip_prefix(dir)
                    .map_err(|e| SecError::Invalid(e.to_string()))?;
                let rel: Vec<String> = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                out.push((rel.join("/"), p));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Read buffer size for hashing; one buffer per worker thread, reused.
const READ_BUF: usize = 1 << 20;

thread_local! {
    static READ_BUFFER: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub fn hash_file(p: &Path) -> Result<(u64, [u8; 32])> {
    let io = |source| SecError::Io {
        path: p.display().to_string(),
        source,
    };
    let mut f = std::fs::File::open(p).map_err(io)?;
    READ_BUFFER.with(|cell| {
        let mut buf = cell.borrow_mut();
        if buf.len() < READ_BUF {
            buf.resize(READ_BUF, 0);
        }
        let mut h = Sha256::new();
        let mut size = 0u64;
        loop {
            let n = match f.read(&mut buf[..]) {
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(source) => return Err(io(source)),
            };
            if n == 0 {
                break;
            }
            size += n as u64;
            h.update(&buf[..n]);
        }
        Ok((size, h.finalize()))
    })
}

pub fn scan(dir: &Path) -> Result<Vec<FileEntry>> {
    let files = list_files(dir)?;
    files
        .par_iter()
        .map(|(rel, p)| {
            hash_file(p).map(|(size, h)| FileEntry {
                path: rel.clone(),
                size,
                sha256: hex(&h),
            })
        })
        .collect()
}

fn leaf(e: &FileEntry) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(&[0]);
    h.update(&(e.path.len() as u64).to_be_bytes());
    h.update(e.path.as_bytes());
    h.update(&e.size.to_be_bytes());
    h.update(e.sha256.as_bytes());
    h.finalize()
}

/// Merkle root with 0x00 leaf / 0x01 node domain separation; odd nodes are promoted.
pub fn merkle_root(files: &[FileEntry]) -> [u8; 32] {
    if files.is_empty() {
        return sha256(b"\x02empty");
    }
    let mut level: Vec<[u8; 32]> = files.iter().map(leaf).collect();
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|c| {
                if c.len() == 1 {
                    c[0]
                } else {
                    let mut h = Sha256::new();
                    h.update(&[1]);
                    h.update(&c[0]);
                    h.update(&c[1]);
                    h.finalize()
                }
            })
            .collect();
    }
    level[0]
}

fn canonical(root: &str, files: &[FileEntry]) -> Vec<u8> {
    let mut s = format!("{FORMAT}\n{root}\n");
    for f in files {
        s.push_str(&format!("{}\t{}\t{}\n", f.path, f.size, f.sha256));
    }
    s.into_bytes()
}

pub fn build(dir: &Path, key: &[u8]) -> Result<Manifest> {
    let files = scan(dir)?;
    let root = hex(&merkle_root(&files));
    let mac = hex(&hmac_sha256(key, &canonical(&root, &files)));
    Ok(Manifest {
        format: FORMAT.into(),
        root,
        files,
        key_id: crate::save::key_id(key),
        mac,
    })
}

/// Check the manifest's signature and internal consistency.
pub fn authenticate(m: &Manifest, key: &[u8]) -> std::result::Result<(), String> {
    if m.format != FORMAT {
        return Err(format!("unsupported manifest format '{}'", m.format));
    }
    let mac = unhex(&m.mac).map_err(|e| e.to_string())?;
    if !ct_eq(&mac, &hmac_sha256(key, &canonical(&m.root, &m.files))) {
        return Err("manifest signature invalid (wrong key or manifest edited)".into());
    }
    if hex(&merkle_root(&m.files)) != m.root {
        return Err("manifest Merkle root does not match its file list".into());
    }
    if m.files.windows(2).any(|w| w[0].path >= w[1].path) {
        return Err("manifest file list is not strictly sorted".into());
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Diff {
    pub modified: Vec<String>,
    pub missing: Vec<String>,
    pub extra: Vec<String>,
    pub unchanged: usize,
}

impl Diff {
    pub fn clean(&self) -> bool {
        self.modified.is_empty() && self.missing.is_empty() && self.extra.is_empty()
    }
}

pub fn diff(expected: &[FileEntry], actual: &[FileEntry]) -> Diff {
    let a: BTreeMap<&str, &FileEntry> = actual.iter().map(|f| (f.path.as_str(), f)).collect();
    let e: BTreeMap<&str, &FileEntry> = expected.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut d = Diff::default();
    for (p, f) in &e {
        match a.get(p) {
            None => d.missing.push(p.to_string()),
            Some(g) if g.sha256 != f.sha256 || g.size != f.size => d.modified.push(p.to_string()),
            Some(_) => d.unchanged += 1,
        }
    }
    d.extra = a
        .keys()
        .filter(|p| !e.contains_key(*p))
        .map(|p| p.to_string())
        .collect();
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("out/test-tmp")
            .join(format!("integrity-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("a.txt"), b"alpha").unwrap();
        std::fs::write(d.join("sub/b.bin"), vec![7u8; 100_000]).unwrap();
        std::fs::write(d.join("sub/c.cfg"), b"x=1").unwrap();
        d
    }

    #[test]
    fn manifest_roundtrip_and_diff() {
        let d = tmpdir("rt");
        let key = b"integrity-test-key-0123456789";
        let m = build(&d, key).unwrap();
        assert_eq!(
            m.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            ["a.txt", "sub/b.bin", "sub/c.cfg"]
        );
        assert!(authenticate(&m, key).is_ok());
        assert!(diff(&m.files, &scan(&d).unwrap()).clean());
        std::fs::write(d.join("a.txt"), b"alphA").unwrap();
        std::fs::remove_file(d.join("sub/c.cfg")).unwrap();
        std::fs::write(d.join("sub/new.dll"), b"evil").unwrap();
        let df = diff(&m.files, &scan(&d).unwrap());
        assert_eq!(
            (df.modified, df.missing, df.extra, df.unchanged),
            (
                vec!["a.txt".to_string()],
                vec!["sub/c.cfg".to_string()],
                vec!["sub/new.dll".to_string()],
                1
            )
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn edited_manifest_rejected() {
        let d = tmpdir("edit");
        let key = b"integrity-test-key-0123456789";
        let mut m = build(&d, key).unwrap();
        m.files[0].sha256 = hex(&sha256(b"forged"));
        assert!(authenticate(&m, key).is_err());
        let m2 = build(&d, key).unwrap();
        assert!(authenticate(&m2, b"some-other-key-0123456789").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn merkle_root_order_sensitive() {
        let e = |p: &str| FileEntry {
            path: p.into(),
            size: 1,
            sha256: "00".into(),
        };
        let a = merkle_root(&[e("a"), e("b"), e("c")]);
        let b = merkle_root(&[e("b"), e("a"), e("c")]);
        assert_ne!(a, b);
        assert_ne!(merkle_root(&[]), merkle_root(&[e("a")]));
    }
}
