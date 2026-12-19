//! Genre kits, part 2: design and balance aids for action-oriented genres.
//!
//! One module per tool plus [`common`] (seeded RNG, statistics, `Vec2`,
//! errors and file helpers). Every binary in `src/bin/` is a thin clap
//! front-end over these modules.

#![forbid(unsafe_code)]

pub mod common;
pub mod framedata;
pub mod gates;
pub mod jump;
pub mod production;
pub mod recoil;
pub mod rhythm;
pub mod sports;
pub mod survival;
pub mod ttk;
pub mod zone;

/// Run a tool body and map the outcome to the shared exit-code convention:
/// `Ok(true)` = 0 (pass), `Ok(false)` = 1 (check failed), `Err` = 2.
pub fn finish(result: anyhow::Result<bool>) -> std::process::ExitCode {
    match result {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::ExitCode::from(2)
        }
    }
}

/// Print a value as pretty JSON.
pub fn print_json<T: serde::Serialize>(v: &T) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}
