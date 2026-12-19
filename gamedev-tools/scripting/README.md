# gdt-scripting: gameplay scripting, data-driven design and modding tools

Ten genre-agnostic command-line tools for gameplay scripting, designer data
and mod support. They are built around a small, sandboxed scripting language
(`scr`), a safe formula language, and a compact TOML schema for data tables.
Every tool accepts `--help` and `--json`. Exit codes are **0** (ok),
**1** (check failed) and **2** (usage or IO error). Every diagnostic on a
text input is printed as `file:line:col: severity[code]: message`.

| Tool | Purpose | Core algorithm |
|------|---------|----------------|
| `scr-lang` | Run, check and disassemble `scr` scripts | Lexer → Pratt parser → bytecode compiler with superinstruction fusion → register-slot stack VM with instruction, memory, depth and stack budgets; `yield` coroutines |
| `scr-bench` | VM and formula benchmarks (fib, loops, lists, host calls, strings), with a `--max-ns-per-op` gate | Best-of-N timing, instructions/s, native reference |
| `scr-schema` | Validate a data directory against a TOML schema | Typed field checks, ranges, enums, unique keys, cross-table refs, loc keys, typo suggestions |
| `scr-csv2data` | Designer CSV → typed JSON tables plus a `GDTB` binary container | RFC 4180 parser with positions, schema-driven coercion, localized-string extraction, interned binary encoding with a round-trip check |
| `scr-formula` | Designer formulas: eval, verify, sweep | Parse once into flat RPN, evaluate many times without allocating; interval arithmetic (proof) plus grid sweep (witnesses) for div-by-zero, NaN and overflow |
| `scr-statemachine` | Declarative state machines (TOML) | Dense `[state × event]` table; formula guards/actions; reachability BFS; nondeterministic-guard search; simulation |
| `scr-mod-sandbox` | Mod policy checker and capability manifest | Host-call allow-lists (globs), loops without yield, `while true` without exit, call-graph recursion, constant-data limits |
| `scr-hotpatch` | Data hot patches | RFC 6902 diff with identity-aware LCS array alignment, guarded `test` ops, atomic apply, rebase of concurrent patches (index remapping) with conflict detection |
| `scr-tags` | Hierarchical gameplay tags (`Ability.Fire.Projectile`) | Interned registry, ancestor bitsets, O(words) `all/any/none` container queries, unknown/unused tag detection |
| `scr-lint` | Linter for `scr` scripts | Scope-aware unused vars/params, shadowing, constant conditions, unreachable code, self-assign, unused functions; fixpoint autofix |

## The `scr` language

```scr
// numbers, strings, bools, nil, lists; let / fn / if / else / while / for / break / continue / return / yield
let waves = 3;
fn wave_size(w) { return min(3 + w * w, 20); }
for w in 1..waves + 1 {
    host.spawn("slime", wave_size(w));   // host.* calls into the game
    yield;                                // hand control back for a frame
}
```

Builtins: `len push pop str floor ceil sqrt abs min max print`. Lists have
reference semantics. Strings concatenate with `+`.

**Sandboxing.** `Limits` caps instructions, heap bytes (strings, lists and
pushes are charged), call depth and value-stack slots. A runaway loop or an
allocation bomb stops with a located runtime error instead of hanging the game.

**VM design.** Values are 16 bytes and instructions are 16 bytes. Locals live in
frame slots, so `let` is a slot store and needs no push or pop. The compiler
fuses common patterns into superinstructions: `GetLocal2`, `IncLocal`
(`x += k`), `AddNum`, `LocalNumJump` / `LocalsJump` / `CmpJump`
(compare-and-branch for `if`/`while`/`for`). The hot loop works on a moved-out
`&mut Vec` (noalias). It takes an inline number fast path for arithmetic and
comparisons, uses a `#[cold]` slow path for everything else, and uses an integer
fast path for `%` (a 32-bit divide when both operands fit).

**Execution form** (`lang/exec.rs`). On first run a module's bytecode is
lowered 1:1 into executable ops (constants inlined, call targets resolved)
plus a second stream where an instruction may be replaced by a
*trace superinstruction* covering it and the next one or two instructions:
loop back-edges (`IncLocal; Jump; LocalsJump` → one op), `a = b op c`,
`x op k` chains, `if x % k == c`, `l[i]` / `l[i] = v` on locals, `f(n - 1)`
calls, `return x`, builtin/host calls whose result is dropped, and more.
Superinstructions only implement the fast path (numbers, valid index, enough
budget); otherwise the VM runs the plain op at the same position, so results,
errors, error locations and instruction counts (each superinstruction counts
as the instructions it covers, and the budget trips on the same instruction)
are exactly those of the plain bytecode. `disasm` still shows the bytecode.

**Formulas** compile to RPN and then to a register program over a 256-entry
`[f64; 256]` file (`variables | constants | temporaries`), so variable and
constant pushes disappear and the evaluator does no bounds checks. Operators run
in the same order on the same values, so results and faults are bit-identical.

## Benchmarks

`scripts/bench.sh` runs the suite (bench-fast profile, median of N runs, each
best-of-5). The table below is the median of 7 interleaved runs of the
pre-pass build and the current build on a shared, noisy 4-core VM (expect
±10%). `ops` are VM instructions: the optimizations leave them, the results
and every budget/error behavior unchanged. See `BENCHMARKS.md` for the
per-change breakdown.

| Benchmark | ops | before ns/op | after ns/op | speedup |
|---|---:|---:|---:|---:|
| fib(25) | 1,213,923 | 4.92 | 3.62 | 1.36x |
| loop_arith(3e6) | 24,000,007 | 4.16 | 3.03 | 1.37x |
| for_range(3e6) | 21,000,009 | 6.32 | 4.06 | 1.56x |
| list_ops(3e5) | 7,200,020 | 7.71 | 4.24 | 1.82x |
| host_calls(5e5) | 5,000,009 | 5.70 | 4.89 | 1.17x |
| strings(2e5) | 2,200,009 | 16.18 | 10.81 | 1.50x |
| formula_eval(2e6), ns/eval | 2,000,000 | 50.68 | 17.98 | 2.82x |

## Examples

```bash
scr-lang run fixtures/scripts/wave_spawner.scr
scr-lang run fixtures/scripts/runaway.scr --max-instructions 200000   # exit 1: budget
scr-lang check fixtures/scripts/bad_undefined.scr                     # did-you-mean hints
scr-lang disasm fixtures/scripts/combat.scr
scr-bench --scale 1 --runs 3 --max-ns-per-op 50
scr-schema validate --schema fixtures/data/schema.toml --data fixtures/data/good --loc fixtures/data/strings.en.json
scr-csv2data --schema fixtures/data/schema.toml fixtures/sheets/good/items.csv fixtures/sheets/good/abilities.csv \
    --out-dir out/csv --binary out/csv/tables.gdtb --loc-out out/csv/strings.json
scr-formula check fixtures/formulas/broken.toml --max-abs 1e9
scr-formula eval "base * (1 + level * 0.1)" --set base=10 --set level=5
scr-formula sweep fixtures/formulas/progression.toml --formula damage --var level=1..10:1 --out out/damage.csv
scr-statemachine check fixtures/machines/broken_door.toml
scr-statemachine simulate fixtures/machines/sentry.toml spot "hit*5" repair --expect idle
scr-mod-sandbox --policy fixtures/mods/policy.toml fixtures/mods/*.scr --manifest out/manifest.json
scr-hotpatch diff fixtures/hotpatch/v1 fixtures/hotpatch/ours --tests --out out/ours.patch.json
scr-hotpatch merge fixtures/hotpatch/v1 out/ours.patch.json out/theirs.patch.json --out out/merged.json
scr-tags query --registry fixtures/tags/registry.tags --data fixtures/data/good --any Element.Fire --none Item
scr-lint fixtures/lint/messy.scr --fix --out-dir out/lint
```

## Formats

* **Schema** (`fixtures/data/schema.toml`): `[tables.<name>]` with `key`,
  optional `file`, `allow_unknown` and `[tables.<name>.fields]`. Field types
  are `string int float bool enum ref loc list`, with `required min max values
  table item max_len`.
* **Formula sheet** (`fixtures/formulas/*.toml`): `[vars] name = { min, max, step }`
  and `[formulas] name = "expr"`. The expression language has `+ - * / % ^`,
  comparisons, `and or not`, `c ? a : b`, and the functions
  `min max clamp floor ceil round abs sqrt pow lerp log exp`.
* **State machine** (`fixtures/machines/*.toml`): `initial`, `events`, `[vars]`
  with ranges, and `[states.X]` with `final`, `on_enter` actions, and
  `on = [{ event, target, guard, actions }]`. The first transition whose guard
  passes fires.
* **Sandbox policy** (`fixtures/mods/policy.toml`): `allowed_hosts` (globs such
  as `ui_*`), `max_constant_bytes`, `max_list_literal`,
  `require_yield_in_loops`, `allow_recursion`, `max_for_iterations`,
  `max_loop_nesting`.
* **Tag registry** (`fixtures/tags/registry.tags`): one dotted tag per line, with
  `#` comments.

## Development

```bash
cargo build && cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --all --check
scripts/smoke.sh            # builds, runs every tool on the fixtures, asserts exit codes
scripts/bench.sh [RUNS]     # bench-fast VM + formula benchmarks, median of RUNS runs
```
