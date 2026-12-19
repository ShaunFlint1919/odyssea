//! ui-tokens: design-token compiler.
use clap::Parser;
use gdt_ui::common::{read_text, report, run_main, write_text};
use gdt_ui::tokens::{compile, emit_csharp, emit_css, emit_rust};
use std::path::PathBuf;

/// Compile TOML design tokens (colors, spacing, typography with `{ref}`
/// references and arithmetic) into resolved JSON and CSS / Rust / C#
/// constants. Fails on reference cycles, unknown references and bad
/// expressions; warns on unused primitive tokens.
#[derive(Parser)]
#[command(name = "ui-tokens", version)]
struct Cli {
    tokens: PathBuf,
    /// Output directory for tokens.json, tokens.css, tokens.rs, Tokens.cs
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// C# class name
    #[arg(long, default_value = "Tokens")]
    class: String,
    /// Source files to scan for semantic token usage (reports unused tokens)
    #[arg(long)]
    usage: Vec<PathBuf>,
    /// Treat warnings (unused tokens) as failures
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn main() {
    run_main(|| {
        let cli = Cli::parse();
        let doc: toml::Table = toml::from_str(&read_text(&cli.tokens)?)
            .map_err(|e| anyhow::anyhow!("{}: {e}", cli.tokens.display()))?;
        let usage = if cli.usage.is_empty() {
            None
        } else {
            let mut s = String::new();
            for p in &cli.usage {
                s.push_str(&read_text(p)?);
                s.push('\n');
            }
            Some(s)
        };
        let c = compile(&doc, usage.as_deref());
        let has_errors = c
            .issues
            .iter()
            .any(|i| i.severity == gdt_ui::common::Severity::Error);
        if let Some(dir) = &cli.out {
            if !has_errors {
                write_text(
                    &dir.join("tokens.json"),
                    &(serde_json::to_string_pretty(&c.tokens)? + "\n"),
                )?;
                write_text(&dir.join("tokens.css"), &emit_css(&c.tokens))?;
                write_text(&dir.join("tokens.rs"), &emit_rust(&c.tokens))?;
                write_text(
                    &dir.join(format!("{}.cs", cli.class)),
                    &emit_csharp(&c.tokens, &cli.class),
                )?;
                if !cli.json {
                    println!("wrote {} token(s) to {}", c.tokens.len(), dir.display());
                }
            } else if !cli.json {
                println!("errors found; no output written");
            }
        } else if !cli.json && !has_errors {
            println!("{}", serde_json::to_string_pretty(&c.tokens)?);
        }
        Ok(report("ui-tokens", &c.issues, cli.json, cli.strict))
    })
}
