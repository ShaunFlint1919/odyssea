//! Signed save envelopes: HMAC-SHA256 over a canonical, length-prefixed
//! encoding of (format version, slot, monotonic counter, payload). Verifying
//! against a server-side counter state detects tampering and rollback/replay
//! of older saves.

use crate::common::{ct_eq, hex, hmac_sha256_parts, sha256, unhex, SecError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAGIC: &str = "GDTSAVE";
pub const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SignedSave {
    pub magic: String,
    pub version: u32,
    pub slot: String,
    pub counter: u64,
    /// First 8 bytes of SHA-256(key), hex; lets the server pick the key.
    pub key_id: String,
    pub payload_hex: String,
    pub mac: String,
}

/// Last accepted counter + MAC per slot (server-side).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CounterState {
    pub slots: BTreeMap<String, SlotState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotState {
    pub counter: u64,
    pub mac: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "status")]
pub enum Verdict {
    Valid,
    BadMagic,
    UnsupportedVersion { version: u32 },
    WrongKey { key_id: String },
    Malformed { reason: String },
    Tampered,
    Rollback { counter: u64, last_seen: u64 },
    Fork { counter: u64 },
}

impl Verdict {
    pub fn ok(&self) -> bool {
        *self == Verdict::Valid
    }
}

pub fn key_id(key: &[u8]) -> String {
    hex(&sha256(key)[..8])
}

fn mac_for(key: &[u8], version: u32, slot: &str, counter: u64, payload: &[u8]) -> [u8; 32] {
    hmac_sha256_parts(
        key,
        &[
            MAGIC.as_bytes(),
            &[0],
            &version.to_be_bytes(),
            &(slot.len() as u32).to_be_bytes(),
            slot.as_bytes(),
            &counter.to_be_bytes(),
            &(payload.len() as u64).to_be_bytes(),
            payload,
        ],
    )
}

pub fn sign(key: &[u8], slot: &str, counter: u64, payload: &[u8]) -> SignedSave {
    SignedSave {
        magic: MAGIC.into(),
        version: FORMAT_VERSION,
        slot: slot.into(),
        counter,
        key_id: key_id(key),
        payload_hex: hex(payload),
        mac: hex(&mac_for(key, FORMAT_VERSION, slot, counter, payload)),
    }
}

/// Authenticate the envelope (no rollback check). Returns the payload.
pub fn authenticate(key: &[u8], s: &SignedSave) -> Result<Vec<u8>, Verdict> {
    if s.magic != MAGIC {
        return Err(Verdict::BadMagic);
    }
    if s.version != FORMAT_VERSION {
        return Err(Verdict::UnsupportedVersion { version: s.version });
    }
    if s.key_id != key_id(key) {
        return Err(Verdict::WrongKey {
            key_id: s.key_id.clone(),
        });
    }
    let payload = unhex(&s.payload_hex).map_err(|e| Verdict::Malformed {
        reason: e.to_string(),
    })?;
    let mac = unhex(&s.mac).map_err(|e| Verdict::Malformed {
        reason: e.to_string(),
    })?;
    let expect = mac_for(key, s.version, &s.slot, s.counter, &payload);
    if !ct_eq(&mac, &expect) {
        return Err(Verdict::Tampered);
    }
    Ok(payload)
}

/// Full verification: authenticity plus monotonic-counter rollback check.
/// When valid and `update` is set, the state advances to this save.
pub fn verify(key: &[u8], s: &SignedSave, state: &mut CounterState, update: bool) -> Verdict {
    if let Err(v) = authenticate(key, s) {
        return v;
    }
    if let Some(last) = state.slots.get(&s.slot) {
        if s.counter < last.counter {
            return Verdict::Rollback {
                counter: s.counter,
                last_seen: last.counter,
            };
        }
        if s.counter == last.counter {
            let same = unhex(&last.mac)
                .map(|m| ct_eq(&m, &unhex(&s.mac).unwrap_or_default()))
                .unwrap_or(false);
            return if same {
                Verdict::Valid
            } else {
                Verdict::Fork { counter: s.counter }
            };
        }
    }
    if update {
        state.slots.insert(
            s.slot.clone(),
            SlotState {
                counter: s.counter,
                mac: s.mac.clone(),
            },
        );
    }
    Verdict::Valid
}

pub fn parse_save(text: &str) -> Result<SignedSave, SecError> {
    serde_json::from_str(text).map_err(|e| SecError::Parse {
        path: "<save>".into(),
        msg: e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";

    #[test]
    fn sign_verify_roundtrip_and_tamper() {
        let s = sign(KEY, "slot1", 3, b"{\"gold\":100}");
        let mut st = CounterState::default();
        assert_eq!(verify(KEY, &s, &mut st, true), Verdict::Valid);
        let mut t = s.clone();
        t.payload_hex = hex(b"{\"gold\":999}");
        assert_eq!(verify(KEY, &t, &mut st, false), Verdict::Tampered);
        let mut c = s.clone();
        c.counter = 4; // counter is authenticated too
        assert_eq!(verify(KEY, &c, &mut st, false), Verdict::Tampered);
        assert!(matches!(
            verify(b"another-key-another-key!", &s, &mut st, false),
            Verdict::WrongKey { .. }
        ));
    }

    #[test]
    fn rollback_and_fork_detected() {
        let mut st = CounterState::default();
        let s5 = sign(KEY, "a", 5, b"five");
        let s4 = sign(KEY, "a", 4, b"four");
        let s5b = sign(KEY, "a", 5, b"five-alt");
        assert!(verify(KEY, &s5, &mut st, true).ok());
        assert_eq!(
            verify(KEY, &s4, &mut st, true),
            Verdict::Rollback {
                counter: 4,
                last_seen: 5
            }
        );
        assert_eq!(
            verify(KEY, &s5b, &mut st, true),
            Verdict::Fork { counter: 5 }
        );
        assert!(
            verify(KEY, &s5, &mut st, true).ok(),
            "re-verifying the same save is idempotent"
        );
        // Other slots are independent.
        assert!(verify(KEY, &sign(KEY, "b", 1, b"x"), &mut st, true).ok());
    }

    #[test]
    fn slot_boundary_is_unambiguous() {
        // Length prefixes prevent ("ab", payload "c") colliding with ("a", "bc").
        assert_ne!(
            mac_for(KEY, 1, "ab", 0, b"c"),
            mac_for(KEY, 1, "a", 0, b"bc")
        );
    }
}
