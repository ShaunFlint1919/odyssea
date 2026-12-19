# gdt-narrative: narrative, RPG systems and content-data tools

These are ten genre-agnostic command-line tools for story, adventure, visual-novel and RPG
games. Each tool's core logic lives in its own module under `src/` (`script`, `play`, `quests`,
`items`, `curves`, `combat`, `crafting`, `save`, `vo`, `lore`, plus `common`). The binaries in
`src/bin/` are thin clap front-ends.

The fixtures use an original setting, **The Saltglass Reach**. It is a storm-wracked archipelago
where lighthouse keepers bottle storms in saltglass jars. Wren Halloway, the apprentice keeper of
Brinehollow, the old keeper Tessaly Vane, and Ibbet Moor, a free captain, stand against Corvan,
a storm-smuggler.

## Tools

| Binary | What it does | Fails (exit 1) when |
|---|---|---|
| `story-script` | Compiles **Tidescript**, a small branching-dialogue language, to JSON. The language has knots, speaker lines with `#ids`, choices with `{conditions}` and `~ effects`, `var` declarations with clamped ranges, `~ set/+=/-=`, `-> goto` and `? cond -> goto`. | It finds an unknown target, an undeclared variable, an unreachable knot, a dead end without `-> END`, a duplicate knot, variable or line id, or a malformed line. Every message includes `file:line`. |
| `story-play` | Runs a story headlessly. Modes are interactive, scripted (`--choices 1,2,1`) and `--explore`. The explorer does an exhaustive BFS over (knot, variables) states and counts distinct endings and complete paths. | It finds a softlock (no choice available) or a trap state (no ending reachable). It also fails when the state cap is exceeded, or with fewer endings than `--min-endings`. For each failure it prints the shortest `--choices` sequence that reproduces it. |
| `story-quests` | Validates the quest graph. It reports the critical path, the main-story path and the maximum reachable level. | It finds a duplicate id, an unknown prerequisite, a prerequisite cycle (Tarjan SCC), an unreachable quest, a reward naming an unknown item (`--items`), or a quest whose level is unreachable with all the XP obtainable before it (checked against the `[curve]`). |
| `story-items` | Validates the item database and summarises it by rarity. | It finds a duplicate or non-snake_case id, an unknown rarity, a stat outside the rarity range or over the rarity budget, a buy price outside the rarity band, `sell >= buy`, a sellable quest item, a missing icon or loc key (`--loc`, `--asset-root`), or a set that references an unknown item. |
| `story-curves` | Builds level tables (table, csv or json) from polynomial, exponential or piecewise curves, with time-to-level from an XP-per-hour model. | A curve is not monotonic, is not smooth (a ratio between successive deltas falls outside `max_delta_ratio`), or takes longer than `max_total_hours`. |
| `story-combat` | Computes damage per round with armour and resistance, effective HP and turns-to-kill matrices. It also runs a seeded Monte-Carlo encounter sim: turn order by speed, healers, crits and variance. | An encounter's win rate is outside its `target_winrate`, a unit is unknown, or unit stats are invalid. |
| `story-crafting` | Reports the cheapest raw cost of every item (Bellman-Ford-style relaxation) and its raw-resource breakdown. `--item X --qty N` prints the cheapest recipe tree. | It finds an unknown input, a recipe cycle (unless `--allow-cycles`), an item that cannot be obtained from base resources, a duplicate recipe, or a recipe that consumes its own output. |
| `story-save` | `inspect` summarises a JSON save and validates it against the quest and item databases. `diff` gives a structural JSON diff plus a semantic one (XP, items, quest transitions, flags). | `inspect` fails on a removed quest or item, an invalid quest state, a quest that is active or done before its prerequisites, a bad quantity, a stack over `max_stack`, or a level/XP mismatch with the curve. `diff --fail-on-regression` fails when a quest moves backwards or a set flag is cleared. |
| `story-vo-coverage` | Reports voice-over coverage per language for script lines, orphan takes, line and word budgets per character, estimated studio minutes and sessions, and a bark matrix. `--missing-csv` exports the lines still to record. | A language is below its required coverage, a required bark context is under-filled, or line ids collide across scripts. |
| `story-lore` | Lints markdown lore docs against a glossary. | It finds a forbidden spelling, an event mentioned with the wrong year, a glossary timeline contradiction, timeline headings out of order, a character age that contradicts the birth year, or ages that disagree across documents. |

All tools support `--help`. Most also take `--json` and `-o/--output FILE`.

Exit codes: `0` means OK, `1` means a check failed, and `2` means a usage, IO or parse error.

## Tidescript in brief

```text
var trust = 0 in 0..3          // integer, clamped to a range
var has_jar = false

== harbor
> Rain needles the quay.                     // narration
@Wren: The lamp is out again. #harbor_dark   // speaker line with a stable VO id
* [Ask Ibbet] -> ibbet ~ trust += 1          // choice with an effect
* [Bottle the storm] {has_jar} -> bottle     // conditional choice
== bottle
~ trust += 1
? trust >= 2 -> ending                       // conditional goto
-> END
```

## Examples

```bash
B=../target/debug   # shared target dir (see ../.cargo/config.toml)
$B/story-script fixtures/script/lighthouse.tide -o out/lighthouse.json
$B/story-play out/lighthouse.json --explore --min-endings 3
$B/story-play fixtures/script/softlock.tide --explore        # exit 1, prints --choices 1,1,1,2
$B/story-play fixtures/script/lighthouse.tide --choices 1,1,2
$B/story-quests fixtures/quests/quests.toml --items fixtures/items/items.toml
$B/story-items fixtures/items/items.toml --loc fixtures/items/loc.toml
$B/story-curves fixtures/curves/curves.toml --curve keeper_xp
$B/story-combat fixtures/combat/combat.toml --trials 5000 --seed 3
$B/story-crafting fixtures/crafting/recipes.toml --item keeper_lantern --qty 3
$B/story-save inspect fixtures/save/slot2_stale.json --quests fixtures/quests/quests.toml --items fixtures/items/items.toml
$B/story-save diff fixtures/save/slot1_day3.json fixtures/save/slot1_day5.json
$B/story-vo-coverage fixtures/vo/vo.toml --script fixtures/script/lighthouse.tide --missing-csv out/missing.csv
$B/story-lore fixtures/lore/glossary.toml fixtures/lore/docs
```

## Fixtures

Each checker has at least one failing input: `script/broken.tide`, `script/softlock.tide`,
`quests/quests_bad.toml`, `items/items_bad.toml`, `curves/curves_bad.toml`,
`combat/combat_bad.toml`, `crafting/recipes_bad.toml`, `save/slot2_stale.json`, `vo/vo_bad.toml`
and `lore/docs_bad/`.

## Verify

```bash
cargo build && cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --all --check
scripts/smoke.sh      # prints "N checks passed"; logs go to out/
```
