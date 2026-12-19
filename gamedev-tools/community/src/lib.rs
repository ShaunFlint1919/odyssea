//! gdt-community: shared library for the community / trust & safety / player
//! support command-line tools (`com-*` binaries).
//!
//! Modules:
//! - [`error`]: the library error type.
//! - [`rng`]: deterministic SplitMix64 generator (every tool takes `--seed`).
//! - [`normalize`]: chat text normalization (case folding, leetspeak and
//!   homoglyph mapping, separator stripping, repeated-letter collapse) with an
//!   offset map back into the original text.
//! - [`aho`]: Aho–Corasick multi-pattern automata (a straightforward baseline
//!   and an optimized dense DFA with identical output).
//! - [`filter`]: the chat filter engine (severity tiers, actions, allowlist).
//! - [`chatgen`]: seeded synthetic chat-log generator (labeled).
//! - [`text`]: tokenization, shingles, MinHash/LSH and union-find helpers.
//! - [`stats`]: small statistics helpers.
//! - [`io`]: file / JSON helpers and the shared exit-code convention.

pub mod aho;
pub mod chatgen;
pub mod error;
pub mod filter;
pub mod io;
pub mod normalize;
pub mod rng;
pub mod stats;
pub mod text;

pub use error::ComError;
