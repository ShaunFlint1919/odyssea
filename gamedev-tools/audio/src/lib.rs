//! gdt-audio: genre-agnostic game audio tooling (one module per command-line tool).
//!
//! | module          | binary            |
//! |-----------------|-------------------|
//! | `sfx_synth`     | `aud-sfx-synth`   |
//! | `loudness`      | `aud-loudness`    |
//! | `loop_finder`   | `aud-loop-finder` |
//! | `trim`          | `aud-trim`        |
//! | `tempo`         | `aud-tempo`       |
//! | `adpcm`         | `aud-adpcm`       |
//! | `bank`          | `aud-bank`        |
//! | `vo_check`      | `aud-vo-check`    |
//! | `mix_graph`     | `aud-mix-graph`   |
//! | `attenuation`   | `aud-attenuation` |
#![forbid(unsafe_code)]

pub mod adpcm;
pub mod attenuation;
pub mod bank;
pub mod common;
pub mod loop_finder;
pub mod loudness;
pub mod mix_graph;
pub mod sfx_synth;
pub mod tempo;
pub mod trim;
pub mod vo_check;
