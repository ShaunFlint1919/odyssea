//! story-combat: RPG combat calculator and seeded encounter simulator.

use clap::Parser;
use gdt_narrative::combat::{run, CombatFile};
use gdt_narrative::common::{
    check_exit, parse_toml, print_diags, read_text, run_main, table, write_output,
};
use std::path::PathBuf;
use std::process::ExitCode;

/// Compute damage-per-round, effective HP and turns-to-kill matrices, and
/// simulate each [[encounter]] (seeded; turn order by speed) to get win rates.
///
/// Fails when an encounter's win rate is outside its target_winrate band or
/// references unknown units.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Combat definition: [formula], [[unit]], [[encounter]].
    input: PathBuf,
    /// Override the number of trials for every encounter.
    #[arg(long)]
    trials: Option<u32>,
    /// Override the RNG seed for every encounter.
    #[arg(long)]
    seed: Option<u64>,
    #[arg(long)]
    json: bool,
    #[arg(short, long)]
    output: Option<PathBuf>,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let file = cli.input.display().to_string();
        let text = read_text(&cli.input)?;
        let mut cf: CombatFile = parse_toml(&text, &file)?;
        for e in &mut cf.encounters {
            if let Some(t) = cli.trials {
                e.trials = t;
            }
            if let Some(s) = cli.seed {
                e.seed = s;
            }
        }
        let (results, d) = run(&cf, &file, &text);
        let out = if cli.json {
            serde_json::to_string_pretty(
                &serde_json::json!({ "encounters": results, "diagnostics": d }),
            )? + "\n"
        } else {
            print_diags(&d);
            let mut s = String::new();
            for r in &results {
                s += &format!(
                    "== {}: win {:.1}% ({}W/{}L/{}D over {} trials), avg {:.1} rounds, {:.2} survivors per win\n",
                    r.name,
                    r.win_rate * 100.0,
                    r.wins,
                    r.losses,
                    r.draws,
                    r.trials,
                    r.avg_rounds,
                    r.avg_survivors_on_win
                );
                let deaths: Vec<String> = r
                    .death_rate
                    .iter()
                    .map(|(k, v)| format!("{k} {:.0}%", v * 100.0))
                    .collect();
                s += &format!("party death rate: {}\n", deaths.join(", "));
                let rows: Vec<Vec<String>> = r
                    .matchups
                    .iter()
                    .map(|m| {
                        vec![
                            m.attacker.clone(),
                            m.defender.clone(),
                            format!("{:.1}", m.dmg_per_round),
                            format!("{:.1}", m.ehp),
                            m.turns_to_kill.map_or("never".into(), |t| t.to_string()),
                        ]
                    })
                    .collect();
                s += &table(&["attacker", "defender", "dmg/round", "EHP", "TTK"], &rows);
                s.push('\n');
            }
            s
        };
        write_output(cli.output.as_deref(), &out)?;
        Ok(check_exit(&d))
    })
}
