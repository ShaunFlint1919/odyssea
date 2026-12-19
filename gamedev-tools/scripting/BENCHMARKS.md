# gdt-scripting benchmark log (second optimization pass)

Machine: shared 4-vCPU Xeon (Sapphire Rapids, KVM), load average ~8 during
all runs, so single numbers swing ±10-20%. Every comparison below is the
median of at least 5 back-to-back or interleaved runs of `scr-bench --runs 5`
(bench-fast profile: thin LTO). "Before" is a build of the sources as they
were at the start of this pass (rebuilt in a scratch directory so it could be
interleaved with the new build).

Behavior check after every change: `cargo test`, `scripts/smoke.sh` with a
diff of `out/` (only timing fields in `bench.json` differ) and a 22,101-line
VM fingerprint: every fixture and edge-case script run with `--json`, an
instruction-budget sweep (every budget from 1 to N+1 for scripts up to 1,500
instructions, ~900 sampled budgets otherwise), memory-budget and depth-limit
sweeps, and `disasm --json`. The fingerprint is byte-identical to the pre-pass
build (results, printed output, heap bytes, instruction counts, error
messages and error line:col). `scr-formula` check/eval/sweep and
`scr-statemachine` outputs (2,950 lines) are identical except for printed
ns/eval timings.

## Per change

| # | Change | Measured effect | Kept |
|---|---|---|---|
| 1 | Execution form: bytecode lowered 1:1 into `X` ops (number constants inlined, call targets resolved) and a fused stream of trace superinstructions with fallback to the plain op (counts and budget trip points preserved) | same-binary A/B, fused vs plain stream (6 interleaved runs): loop_arith 4.07 → 2.72 ns/op (1.50x), for_range 5.18 → 3.96 (1.31x) | yes |
| 2 | `Value` display writes straight into the destination (`Display` and string `+` used to format into a temporary `String`, then copy); numbers formatted without a temporary | strings 16.1 → ~9.3 ns/op (~1.7x, together with #1's `LocalBuiltin1`/`ArithSet`) | yes |
| 3 | Formula register machine: RPN → register program over a `[f64; 256]` file with variables and constants as operands (no stack traffic, `u8` indices, no bounds checks) | formula_eval 37.8 → 21.5 ns/eval (1.76x) | yes |
| 4 | Call superinstructions `LocalAddNum/GetLocal + Call` (e.g. `fib(n - 1)`) | variant build without them, 7 interleaved runs: fib 3.91 → 3.62 ns/op (8%) | yes |
| 5 | `fast_mod`: 32-bit unsigned divide when both operands are non-negative integers below 2^32 (same result as `rem_euclid`) | variant build without it, 6 interleaved runs: for_range 3.92 → 3.70 (6%), loop_arith 2.82 → 2.73 (3%) | yes |
| 6 | Formula `%` kept out of line (`#[inline(never)]`), so the larger `fast_mod` does not bloat the register evaluator's dispatch loop | formula_eval 22.0 → 17.8 ns/eval (1.24x); VM benchmarks unchanged | yes |

## Totals (7 interleaved runs, before vs after)

| Benchmark | ops | before ns/op | after ns/op | speedup |
|---|---:|---:|---:|---:|
| fib(25) | 1,213,923 | 4.92 | 3.62 | 1.36x |
| loop_arith(3e6) | 24,000,007 | 4.16 | 3.03 | 1.37x |
| for_range(3e6) | 21,000,009 | 6.32 | 4.06 | 1.56x |
| list_ops(3e5) | 7,200,020 | 7.71 | 4.24 | 1.82x |
| host_calls(5e5) | 5,000,009 | 5.70 | 4.89 | 1.17x |
| strings(2e5) | 2,200,009 | 16.18 | 10.81 | 1.50x |
| formula_eval(2e6), ns/eval | 2,000,000 | 50.68 | 17.98 | 2.82x |

## Considered and skipped

* **Superinstructions that change instruction counts.** Every superinstruction
  charges the instructions it covers and only runs when they all fit in the
  remaining budget, so `ops`, `--max-instructions` trip points and error
  locations are unchanged.
* **`Rc<str>` strings** (one allocation instead of two per string): changes
  the public `Value::Str(Rc<String>)` type that embedders and hosts use.
* **Stale-slot value stack (explicit `sp`, no `Vec::push`/`pop`)**: keeps
  dropped values alive longer (list `Rc`s), which changes memory lifetime.
* **Constant folding** in scr/formulas: the compiler output (`disasm`) is
  user-visible, so it would change; the register form already removes the
  constant pushes in formulas.
