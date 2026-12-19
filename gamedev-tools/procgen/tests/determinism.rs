//! End-to-end: every generator is byte-identical for the same seed, differs
//! for another seed, and checkers return the documented exit codes.

use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn fx(name: &str) -> String {
    root()
        .join("fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn out(name: &str) -> String {
    let d = root().join("out").join("test");
    std::fs::create_dir_all(&d).unwrap();
    d.join(name).to_string_lossy().into_owned()
}

fn run(bin: &str, args: &[String]) -> (i32, Vec<u8>) {
    let o = Command::new(bin).args(args).output().expect("spawn");
    (o.status.code().unwrap_or(-1), o.stdout)
}

/// Run with seed 1 twice and seed 2 once; compare stdout plus any file outputs.
fn check(bin: &str, args: &[&str], files: &[&str]) {
    let mut results = Vec::new();
    for (k, seed) in ["1", "1", "2"].iter().enumerate() {
        let mut a: Vec<String> = args
            .iter()
            .map(|s| s.replace("{k}", &k.to_string()))
            .collect();
        a.push("--seed".into());
        a.push(seed.to_string());
        let (code, stdout) = run(bin, &a);
        assert_eq!(code, 0, "{bin} {a:?}");
        // output paths embed {k}; normalise them so runs are comparable
        let mut text = String::from_utf8_lossy(&stdout).into_owned();
        let mut blob = Vec::new();
        for f in files {
            let p = f.replace("{k}", &k.to_string());
            text = text.replace(&p, "FILE");
            blob.extend(std::fs::read(&p).unwrap_or_else(|_| panic!("missing {p}")));
        }
        blob.extend(text.into_bytes());
        results.push(blob);
    }
    assert!(
        results[0] == results[1],
        "{bin}: same seed must be byte-identical"
    );
    assert!(
        results[0] != results[2],
        "{bin}: different seed should differ"
    );
}

#[test]
fn generators_are_deterministic() {
    check(
        env!("CARGO_BIN_EXE_pcg-names"),
        &[&fx("names_corpus.txt"), "-n", "30", "--json"],
        &[],
    );
    check(
        env!("CARGO_BIN_EXE_pcg-grammar"),
        &["gen", &fx("tavern_grammar.json"), "-n", "20", "--json"],
        &[],
    );
    let sp = out("sprites-{k}.png");
    check(
        env!("CARGO_BIN_EXE_pcg-sprites"),
        &["--template", "random", "--out", &sp],
        &[&sp],
    );
    check(
        env!("CARGO_BIN_EXE_pcg-items"),
        &["gen", &fx("items.toml"), "-n", "50", "--json"],
        &[],
    );
    check(
        env!("CARGO_BIN_EXE_pcg-quests"),
        &[
            "gen",
            "--world",
            &fx("world.json"),
            "--templates",
            &fx("quest_templates.json"),
            "-n",
            "8",
            "--json",
        ],
        &[],
    );
    let (mid, wav) = (out("song-{k}.mid"), out("song-{k}.wav"));
    check(
        env!("CARGO_BIN_EXE_pcg-music"),
        &[
            "gen", "--bars", "4", "--mid", &mid, "--wav", &wav, "--rate", "8000",
        ],
        &[&mid, &wav],
    );
    check(
        env!("CARGO_BIN_EXE_pcg-npc"),
        &["gen", &fx("town.toml"), "--json"],
        &[],
    );
    check(
        env!("CARGO_BIN_EXE_pcg-puzzle-gen"),
        &["gen", "--width", "12", "--height", "12", "--json"],
        &[],
    );
    let svg = out("plant-{k}.svg");
    check(
        env!("CARGO_BIN_EXE_pcg-lsystem"),
        &["--preset", "plant", "--svg", &svg],
        &[&svg],
    );
    check(env!("CARGO_BIN_EXE_pcg-palette"), &["gen", "--json"], &[]);
    check(env!("CARGO_BIN_EXE_pcg-conlang"), &["--json"], &[]);
}

#[test]
fn checkers_fail_on_bad_input() {
    let cases: Vec<(&str, Vec<String>)> = vec![
        (
            env!("CARGO_BIN_EXE_pcg-grammar"),
            vec!["check".into(), fx("broken_grammar.json")],
        ),
        (
            env!("CARGO_BIN_EXE_pcg-items"),
            vec!["check".into(), fx("items_broken.toml")],
        ),
        (
            env!("CARGO_BIN_EXE_pcg-quests"),
            vec![
                "check".into(),
                "--world".into(),
                fx("world.json"),
                "--quests".into(),
                fx("quests_broken.json"),
            ],
        ),
        (
            env!("CARGO_BIN_EXE_pcg-music"),
            vec!["check".into(), fx("broken.mid")],
        ),
        (
            env!("CARGO_BIN_EXE_pcg-npc"),
            vec!["check".into(), fx("town.toml"), fx("schedule_broken.json")],
        ),
        (
            env!("CARGO_BIN_EXE_pcg-puzzle-gen"),
            vec!["solve".into(), fx("ambiguous_clues.json")],
        ),
        (
            env!("CARGO_BIN_EXE_pcg-lsystem"),
            vec!["--file".into(), fx("broken_lsystem.toml")],
        ),
        (
            env!("CARGO_BIN_EXE_pcg-variety"),
            vec![
                fx("variety_collapsed.jsonl"),
                "--field".into(),
                "name".into(),
            ],
        ),
    ];
    for (bin, args) in cases {
        assert_eq!(run(bin, &args).0, 1, "{bin} {args:?}");
    }
    // usage / IO errors exit 2
    assert_eq!(
        run(
            env!("CARGO_BIN_EXE_pcg-names"),
            &["/nonexistent/corpus.txt".into()]
        )
        .0,
        2
    );
    assert_eq!(
        run(
            env!("CARGO_BIN_EXE_pcg-items"),
            &["gen".into(), "--bogus".into()]
        )
        .0,
        2
    );
}
