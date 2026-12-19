#!/usr/bin/env bash
# Reproduces the BENCHMARKS.md workloads: builds with the bench-fast profile,
# generates large inputs into $BENCH_DIR and prints the median wall time of
# $RUNS runs per workload. Set BIN=<dir> to time other binaries (e.g. an
# older build) on the same inputs.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
RUNS="${RUNS:-5}"
BENCH_DIR="${BENCH_DIR:-${TMPDIR:-/tmp}/gdt-narrative-bench}"
mkdir -p "$BENCH_DIR"
if [[ -z "${BIN:-}" ]]; then
  cargo build --quiet --profile bench-fast
  TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
  BIN="$TARGET_DIR/bench-fast"
fi
D="$BENCH_DIR"
F="$ROOT/fixtures"

python3 - "$F" "$D" <<'PY'
import glob, os, random, sys
F, d = sys.argv[1], sys.argv[2]
p = lambda n: os.path.join(d, n)
if not os.path.exists(p("big.tide")):
    random.seed(8)
    K = 600
    L = ["var a = 0 in 0..9\nvar b = 0 in 0..9\nvar c = 0 in 0..5\nvar flag = false\n"]
    names = ["k%d" % i for i in range(K)]
    for i, n in enumerate(names):
        L.append("== %s" % n)
        L.append("@Wren: Line number %d for testing. #l%d_a" % (i, i))
        if i % 7 == 0:
            L.append("? a >= 5 and flag -> %s" % random.choice(names))
        if i % 5 == 0:
            L.append("~ c += 1")
        nxt = names[i + 1] if i + 1 < K else "end0"
        L.append("* [Onward %d] -> %s %s" % (i, nxt, random.choice(["~ a += 1", "~ b += 1", ""])))
        for j in range(2):
            tgt = random.choice(names) if random.random() > 0.05 else "end%d" % (i % 5)
            eff = random.choice(["~ a += 1", "~ b += 1", "~ a -= 1", "~ b -= 2", "~ flag = true", ""])
            cond = random.choice(["", "", "{a < 8}", "{b >= 2}", "{not flag}"])
            L.append("* [Choice %d of %d] %s -> %s %s" % (j, i, cond, tgt, eff))
        L.append("")
    for e in range(5):
        L.append("== end%d\n@Wren: The end %d. #end%d\n-> END\n" % (e, e, e))
    open(p("big.tide"), "w").write("\n".join(L))
if not os.path.exists(p("recipes_big.toml")):
    random.seed(3)
    L = ['[[resource]]\nid = "r%d"\ncost = %.2f\n' % (i, random.uniform(0.5, 5)) for i in range(40)]
    items = ["r%d" % i for i in range(40)]
    for layer in range(12):
        new = []
        for k in range(250):
            out = "i%d_%d" % (layer, k)
            for alt in range(2):
                ins = {}
                for _ in range(random.randint(1, 4)):
                    ins[random.choice(items[-400:])] = random.randint(1, 3)
                L.append('[[recipe]]\nid = "c%d_%d_%d"\noutput = "%s"\ninputs = { %s }\nstation = "kiln"\n'
                         % (layer, k, alt, out, ", ".join("%s = %d" % kv for kv in ins.items())))
            new.append(out)
        items += new
    open(p("recipes_big.toml"), "w").write("\n".join(L))
if not os.path.exists(p("items_big.toml")):
    random.seed(5)
    hdr = open(F + "/items/items.toml").read().split("[[item]]")[0]
    L = [hdr]
    for i in range(8000):
        r = random.choice(["common", "rare", "relic"])
        L.append('[[item]]\nid = "item_%05d"\nname = "Item %d"\nrarity = "%s"\nkind = "material"\nstats = { capacity = %d }\nbuy = %d\nsell = %d\nmax_stack = 5\n'
                 % (i, i, r, random.randint(0, 6), random.randint(30, 500), random.randint(1, 20)))
    open(p("items_big.toml"), "w").write("\n".join(L))
if not os.path.exists(p("quests_big.toml")):
    random.seed(6)
    L = ['[curve]\nkind = "exponential"\nbase = 100.0\ngrowth = 1.3\nmax_level = 20\n']
    for i in range(5000):
        req = ["q%d" % random.randrange(i) for _ in range(random.randint(0, 2))] if i else []
        if random.random() < 0.02:
            req.append("q_missing%d" % i)
        L.append('[[quest]]\nid = "q%d"\nname = "Quest %d"\nlevel = %d\nxp = %d\nrequires = [%s]\n'
                 % (i, i, random.randint(1, 20), random.choice([0, 50, 120, 300]), ", ".join('"%s"' % r for r in req)))
    open(p("quests_big.toml"), "w").write("\n".join(L))
if not os.path.isdir(p("lore_docs")):
    os.makedirs(p("lore_docs"))
    random.seed(1)
    src = [open(x).read() for x in sorted(glob.glob(F + "/lore/docs/*.md") + glob.glob(F + "/lore/docs_bad/*.md"))]
    filler = ["The tide rose over the Reach while the keepers watched the light.",
              "Nobody in Brinehollow spoke of the storm jars after that winter."]
    for i in range(1200):
        with open(p("lore_docs/doc%04d.md" % i), "w") as fh:
            for k in range(60):
                fh.write(random.choice(src) if k % 10 == 0 else random.choice(filler) + "\n")
PY

median() {
  local ts=() s e
  for ((i = 0; i < RUNS; i++)); do
    s=$(date +%s%N)
    "$@" >/dev/null 2>&1 || true
    e=$(date +%s%N)
    ts+=($(((e - s) / 1000000)))
  done
  printf '%s\n' "${ts[@]}" | sort -n | sed -n "$(((RUNS + 1) / 2))p"
}
printf '%-58s %10s\n' "workload" "median ms"
bench() {
  local label="$1"
  shift
  printf '%-58s %10s\n' "$label" "$(median "$@")"
}
bench "story-items 8000 items (many findings)" "$BIN/story-items" "$D/items_big.toml"
bench "story-crafting 6000 recipes, 12 layers" "$BIN/story-crafting" "$D/recipes_big.toml"
bench "story-quests 5000 quests" "$BIN/story-quests" "$D/quests_big.toml"
bench "story-combat combat.toml --trials 200000" "$BIN/story-combat" "$F/combat/combat.toml" --trials 200000
bench "story-play --explore, 605 knots (556k states)" "$BIN/story-play" "$D/big.tide" --explore --max-states 3000000
bench "story-lore 1200 docs" "$BIN/story-lore" "$F/lore/glossary.toml" "$D/lore_docs"
