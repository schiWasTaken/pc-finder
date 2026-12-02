# Rust backend migration notes

Status: experimental compatibility implementation based on PC Finder v7.

## Java source behavior reviewed

### `path`

The original `entry.path.PathCore` is a geometry-first pipeline, not a loop over queue permutations. `PathEntryPoint` builds `SeparableMinos`, `FilterOnDemandBasicSolutions`, and `PerfectPackSearcher`; `ForPathSolutionFilter` prunes by valid piece counters and line-clear dependency keys. `PathCore` then converts each packed geometry into operations, asks `BuildUpStream.existsValidBuildPatternDirectly(...)` for chronological build orders that are actually reachable, and matches those orders against the generated pattern/hold sequences through `ValidPiecesPool` and `ReverseOrderLookUp`.

The Rust Path implementation has now been restructured around the same stage boundaries:

1. Convert the 10×clear-line region into an exact-cover target mask.
2. Generate geometric placements for all seven piece types and four orientations, independent of queue order.
3. Search exact covers while pruning against the set of allowed piece-count vectors from the pattern generator. A single geometry traversal handles all counters rather than repeating the same packing search per queue or per counter.
4. For each complete target layout, enumerate build orders. Each operation is translated through the rows already cleared, then checked against Bitris' reachable-placement set and applied to the board.
5. Reproduce `ValidPiecesPool`: generate the hold-forward `allPieces` and `validPieces` sets from the pattern stream, then reverse-map each valid build order through the stack-order rules of `ReverseOrderLookUp`, expand its optional wildcard, and intersect with `allPieces`.
6. Use the resulting queue-coverage set for probability and for the Unique/Minimal result layers.

This is an independent Rust exact-cover implementation of the geometry-first design, **not yet a literal port** of Java's `SeparableMinos` / `ColumnField` / `PerfectPackSearcher` internals. It deliberately does not enumerate queue permutations as the outer search. Its current geometric region requires the complete field to fit within the selected 1–10 clear-line region; Java's width-two/width-three packing implementation may support additional edge cases. Exact parity against Java's reference corpus is still required before calling it compatible.

Relevant upstream sources:
- https://github.com/knewjade/solution-finder/blob/0e7c935a5399159a3d9c42fb8721e3c6842ae17d/src/main/java/entry/path/PathEntryPoint.java
- https://github.com/knewjade/solution-finder/blob/0e7c935a5399159a3d9c42fb8721e3c6842ae17d/src/main/java/entry/path/PathCore.java
- https://github.com/knewjade/solution-finder/blob/0e7c935a5399159a3d9c42fb8721e3c6842ae17d/src/main/java/entry/path/ForPathSolutionFilter.java
- https://github.com/knewjade/solution-finder/blob/0e7c935a5399159a3d9c42fb8721e3c6842ae17d/src/main/java/common/buildup/BuildUpStream.java
- https://github.com/knewjade/solution-finder/blob/0e7c935a5399159a3d9c42fb8721e3c6842ae17d/src/main/java/common/ValidPiecesPool.java
- https://github.com/knewjade/solution-finder/blob/0e7c935a5399159a3d9c42fb8721e3c6842ae17d/src/main/java/common/order/ReverseOrderLookUp.java

### `percent`

The original `entry.percent.PercentEntryPoint`:

1. Validates the field and calculates the number of pieces needed from its empty cells.
2. Builds a `PatternGenerator` from the supplied pattern expressions.
3. Calculates the pop count as the required piece count, or one more piece when Hold is enabled and the supplied pattern depth is greater than the required depth.
4. Uses `NormalEnumeratePieces` to enumerate and deduplicate piece sequences, truncating longer patterns to the appropriate required prefix.
5. Passes those sequences to `PercentCore`, which uses the configured candidate/reachability implementations and creates an `AnalyzeTree` from successful and failed sequences.

Relevant upstream sources:
- https://github.com/knewjade/solution-finder/blob/main/src/main/java/entry/percent/PercentEntryPoint.java
- https://github.com/knewjade/solution-finder/blob/main/src/main/java/entry/searching_pieces/NormalEnumeratePieces.java
- https://github.com/knewjade/solution-finder/blob/main/src/main/java/entry/percent/PercentCore.java

The Rust implementation follows the piece-depth/pop-count rule and deduplicates queue prefixes. It evaluates each uncached queue with a memoized Bitris reachable-placement DFS and shares results through a trie model of `ConcurrentVisitedTree`: exact failures are cached, successful hold results are expanded with the `OrderLookup.reverseBlocks` stack-order algorithm, and successful no-hold results are expanded through a reachable build-up pass. The checker is still an independent implementation of `SimpleSearcherCore`/`Candidate`; numerical parity remains unverified.

### Other commands expected by the current wrapper

The v7 frontend's active first-stage calls are Path and Percent. Its current B2B, Combo, and Quad End work is performed by the browser's Tetris Workout worker against Path targets. Legacy evaluation/cover parsing remains in `index.html` for compatibility with older in-memory job payloads, but the current UI does not start a Java `cover` command or require a backend `/api/evaluate` endpoint. This prototype therefore implements the active `/api/run` modes (`path` and `percent`) and the surrounding API routes the browser actually calls.

## Reference baseline captured with Solution Finder 1.43

Sample field:

```text
v115@zgA8IeC8GeD8CeG8AeywH8wwC8JeAgH
```

Pattern:

```text
[IOSZLJ]!, *p4
```

Using Hold and the sample's five-piece requirement, the bundled Java 1.43 run reported:

- Path Unique: 2
- Path Minimal: 2
- Enumerated queue sequences: 720
- Percent success: 98.06% (706 / 720)

A second Java 1.43 fixture was reproduced during the Path architecture review:

- Path Fumen `v115@9gB8HeC8EeF8BeH8CeC8JeAgH`, pattern `*p7, *p3`, 5 clear lines, Hold enabled, Softdrop, 8 threads → 250 Unique and 130 Minimal paths.
- Percent with 7 necessary pieces and pop count 8 → 1,058,400 raw combinations, 35,280 deduplicated queues, 100.00% (35,280 / 35,280).

These are Java reference values, not claimed Rust results. Rust regression tests have been authored for the parser, sample field, spawn coordinates, basic SRS I-piece reachability, hold-order transforms, empty/preloaded Hold transitions, no-hold build-order reuse, and Fumen line-clear round trips. They have **not** been executed here because this build environment has no Rust toolchain or access to download one.

## Additional regression fixture: known T already used

Input Fumen:

```text
v115@zgA8IeC8GeD8CeG8AeywH8wwC8JeAgH
```

Java Solution Finder 1.43 was run with `--clear-line 5`, `--patterns [^T]!`, `--hold use`, `--drop soft`, and 8 threads. This models T already used in the current bag, leaving the other six pieces available. Java reports 3 Unique and 3 Minimal paths from 720 input sequences. One of the target layouts has a line-clearing build order ending in I (`L-Left O-Spawn J-Spawn S-Spawn I-Spawn`); this is the relevant target for the frontend Quad End regression. The Java `path` command itself does not classify Quad End; that check belongs to PC Finder's Tetris Workout second layer.

For the same Fumen with no known pieces, Java was also run with `--patterns *p7, *p3` (same hold/drop/thread settings). It reports 6 Unique and 6 Minimal paths from 5,040 input sequences; the search phase took about 4.05 seconds in this environment. This is a useful baseline for the unrestricted-queue performance case.

The Java source also confirms two implementation details now reflected in Rust:

- `ForPathSolutionFilter` derives its counters from the original `PatternGenerator` and accepts a partial packing when the available counter contains the pieces already used. This is why an unrestricted 7-bag should be one counter constraint, not 21 separate five-piece subset constraints.
- `PathCore` collects reachable build orders, checks them against `ValidPiecesPool`, and only then applies `ReverseOrderLookUp` to find compatible original queue sequences. The Rust backend now lazily performs that reverse lookup for each distinct reachable build order instead of eagerly constructing every possible order-to-queue mapping.

The frontend extended-search regressions were separate from Java Path queue matching:

- Quad End depended on the final placement, but the worker memo key merged different completed orders that reached the same empty board and remaining mask. The key now preserves whether the terminal placement was an I-piece quad.
- B2B tracking previously rejected an ordinary clear even when it occurred before the first difficult clear. B2B starts at the first difficult clear; only a later ordinary clear breaks the chain. The target worker and Fumen replay filter now use that same state transition.
- Known current/queue/hold constraints are now checked incrementally inside the Tetris Workout worker when such chronological information is present. This is separate from Java Path's geometry-first queue matching; with no known chronological pieces, the second layer does not apply a queue-order restriction.

## Bitris integration

The implementation depends on the `bitris` package from `https://github.com/knewjade/bitris` on the `main` branch. The upstream repository currently declares package version `0.3.0`; Cargo resolves the Git source and records the exact commit in `Cargo.lock` after the first successful build. It uses:

- `Board64` for the 10-column board state.
- `MoveRules::srs(AllowMove::Harddrop|Softdrop)` for reachable placements.
- `generate_minimized_moves` to enumerate placements without returning duplicate block formations in different orientations.
- `BlPlacement::place_on_and_clear_lines` to apply a candidate placement and clear complete rows.
- `Page::next_page` to apply an already-locked Fumen operation, including its line-clear/rise/mirror transition, before using that page as the search field.
- A shared immutable board/piece move cache, `Arc`-backed placement lists, Rayon queue parallelism, bounded per-queue DFS, and bounded pattern expansion.

Spawn positions are calculated from Bitris' bottom-left coordinate anchor so all seven pieces begin with the same SRS rotation center; O is the one piece whose North orientation has a different bottom-left offset.

Bitris is currently marked alpha upstream and describes its goal as reimplementing some Solution Finder commands; its API is not yet stable. Its SRS kick table explicitly does not implement 180-degree rotations. Using the upstream Git repository is necessary because Bitris is not published to crates.io. Once Cargo resolves it successfully, commit `Cargo.lock` to pin the exact commit used by the project.

Upstream:
- https://github.com/knewjade/bitris
- https://github.com/knewjade/bitris/blob/main/src/moves.rs
- https://github.com/knewjade/bitris/blob/main/src/boards/board.rs

## Current implementation boundaries

- Path now emits both Unique and Minimal HTML layers. Its pattern handling follows the `ValidPiecesPool` forward/reverse hold transformations, and Minimal selection is based on maximal queue-coverage sets like `Selector`.
- Path uses a geometry-first exact-cover traversal plus a separate build-up/reachability pass. It is an independent implementation, not a literal port of Solution Finder's `SeparableMinos` / `ColumnField` / `PerfectPackSearcher` internals. It currently requires the complete field to fit inside the selected clear-line region.
- Percent now shares exact failures and successful hold/no-hold results through a trie corresponding to `ConcurrentVisitedTree`. The per-queue Bitris checker remains independent of Java's `SimpleSearcherCore` / `Candidate` implementation.
- Pattern parsing supports the syntax emitted by the current PC Finder frontend; it is not a full Solution Finder parser.
- SRS 180 rotation is unsupported by Bitris 0.3.0.
- Pattern expansion remains bounded at 20 required pieces and 250,000 unique sequences. Percent still uses a 200,000-state-per-queue cap. Path uses a 25,000 distinct target-layout output cap and a 50,000-entry board/piece move cache; geometry search is parallelized across first-cell branches with up to 16 workers.
- Reaching a bound marks output incomplete. A capped search must not be interpreted as a definitive negative result.
- The browser still loads Tetris Workout and JavaScript Fumen code from external hosts. Only the local server and first-stage solver have moved to Rust.

## Recommended compatibility work

Before removing the experimental label:

1. Build the Rust backend on Windows, Linux, and macOS; commit the generated `Cargo.lock`.
2. Run both Java reference fixtures and compare Path Unique target groups, Fumen operations, queue coverage, Minimal selection, Percent success rate, and prefix tree.
3. Add a corpus covering no-Hold, Hold, preloaded Hold, known current piece, queue crossing a 7-bag boundary, bracket choices, permutations, and locked-operation Fumens.
4. Differential-test the independent Bitris checker against Java's `Candidate` and `SimpleSearcherCore`, including hold exhaustion and line-clear edge cases.
5. Compare the exact-cover/build-up pipeline against Java on a broader field corpus; investigate column-field packing differences, line-clear dependency keys, and fields with blocks above the selected region.
6. Benchmark worst-case packing, build-up, and visited-trie expansion; add run-wide state budgets and explicit lower-bound reporting before exposing this backend as a release build.

Do not delete a Java reference build from the maintainer's local regression environment until this corpus is stable. The distributed application itself no longer includes Java artifacts.

## 2026-12-01 queue-permutation follow-up

The Java 1.43 reference was rerun for the reported T-already-used case:

- Fumen: `v115@zgA8IeC8GeD8CeG8AeywH8wwC8JeAgH`
- Pattern: `[^T]!`
- Clear lines: 5; Hold: use; Drop: soft; Threads: 8
- Java Path: 3 Unique and 3 Minimal results from 720 input sequences.
- The relevant Quad End target is **L-Left O-Spawn J-Spawn S-Spawn I-Spawn**. The final I placement is the four-line clear.
- Java reports 208/720 (28.9%) queue coverage for that target. This confirms that piece-multiset-only queue coverage would overcount; exact hold-aware reverse-order matching must be retained.

The Java `PathCore` architecture is important here: it collects reachable build orders, tests those orders against `ValidPiecesPool`, and uses `ReverseOrderLookUp` to map each valid placement order back to supported queue sequences. Its `getValidSpecifiedPatterns` path separately uses `BuildUp.existsValidByOrderWithHold` to test explicitly supplied chronological patterns. The Rust Path implementation keeps the reverse lookup lazy and does not run one full reachability search per queue permutation.

For the frontend second layer, the failure mode was different: B2B/Quad End returned the first reachable target-layout order and only afterward applied the known queue filter. A valid alternative order could therefore be hidden by an earlier order that did not match the known queue. Queue/hold feasibility is now part of the worker DFS; the memo key retains the chronological piece-type prefix when such constraints exist. With no active piece, visible queue, or preloaded hold, the worker does not impose a chronological order. If used-piece history exists, however, it still checks the placement order against the unordered set of pieces remaining in that bag (and any configured later-bag draws). Only a completely unknown bag skips queue feasibility checking entirely.

The 02 / Queue summary explicitly includes current-bag used pieces and known current-bag queue pieces in its known count. It is calculated independently of pattern validation so an invalid queue cannot leave stale counts on screen. A preloaded hold marked as belonging to the previous bag is shown separately rather than silently mixed into the current-bag count. The second-layer known-piece filter also retains history-only bag constraints when no chronological queue piece is entered.

For unrestricted-pattern setup performance, Path's forward-hold expansion, valid-order set construction, piece-counter set construction, and reverse lookup index creation now use Rayon parallel iterators. The exact set semantics are preserved; no approximate multiset-only queue coverage shortcut is used.

Pinned Java source references used for this pass (Solution Finder commit `0e7c935a5399159a3d9c42fb8721e3c6842ae17d`):

- `PathCore`: https://github.com/knewjade/solution-finder/blob/0e7c935a5399159a3d9c42fb8721e3c6842ae17d/src/main/java/entry/path/PathCore.java
- `ValidPiecesPool`: https://github.com/knewjade/solution-finder/blob/0e7c935a5399159a3d9c42fb8721e3c6842ae17d/src/main/java/common/ValidPiecesPool.java
- `ReverseOrderLookUp`: https://github.com/knewjade/solution-finder/blob/0e7c935a5399159a3d9c42fb8721e3c6842ae17d/src/main/java/common/order/ReverseOrderLookUp.java
- `BuildUp`: https://github.com/knewjade/solution-finder/blob/0e7c935a5399159a3d9c42fb8721e3c6842ae17d/src/main/java/common/buildup/BuildUp.java

## Unconstrained-bag handling in the Tetris Workout second layer

This section describes the frontend Tetris Workout target-order worker, not the first-stage Path/Probability solver. When the second layer has no active piece, visible queue, or preloaded hold, it does not impose a chronological queue order. It checks reachable target-layout orders by choosing arbitrary unused pieces from each configured bag as they are drawn, retaining the 7-bag no-duplicate rule and one-slot hold behavior. This avoids rejecting a valid B2B/Combo/Quad End setup merely because no chronological queue was supplied. The first-stage Path/Probability solver separately retains the exact hold-aware queue-prefix coverage described in the 2026-12-02 default-parity section below.

The Tetris Workout target-order worker keeps Quad End as a final I-piece four-line clear. Its terminal memo distinction and success test therefore do not add a second, redundant all-clear requirement beyond the target search's completed empty-board check. The native B2B replay verifier now reuses the replay's general spin classification, including non-T immobility-based all-spins, rather than reclassifying difficult spin clears as T-only.

## History-only queue-filter regression

When no active piece, visible queue, or preloaded hold is entered, `buildQueueCheckConfig` now distinguishes a completely unknown bag from a bag with used-piece history. The former skips queue checks; the latter passes the remaining current-bag piece set to the second-layer worker. This lets alternative placement orders such as `L-O-J-S-I` be checked against a bag where T has already been used, without inventing a chronological order.

## 2026-12-02 default Path and probability parity

The default no-information pattern `*p7, *p3` exposed a distinction that the earlier unordered-bag fast path had collapsed. For a seven-placement Path target with Hold enabled, Solution Finder uses:

- 7 placements (`maxDepth`),
- 8 original queue draws (`popCount`), and
- the complete 10-piece source pattern for allowed piece-count multisets.

Those counts are not interchangeable. The Rust implementation now retains a bounded 9-token source prefix for the forward/reverse hold transforms, builds the 8-token original queue-prefix set separately, and constructs allowed piece counters from the full current- and next-bag draw counts. The 216,720 hold-reachable 8-token orders are used only for Unique/Minimal coverage dominance. The 35,280 original 8-draw queue prefixes are used for displayed queue coverage and Percent probability. Unknown queue chronology is not tested as a single fixed order.

For the default Fumen `v115@9gB8HeC8EeF8BeH8CeC8JeAgH` with `*p7, *p3`, the pinned Java reference gives 250 Unique and 130 Minimal results. An ignored Rust integration regression now asserts those two values, along with 100.00% (`35,280/35,280`) Percent coverage. A smaller non-ignored pool test checks the source-prefix, hold-expanded, and full-bag counter cardinalities.

Percent uses the same geometry and Java-compatible reverse-hold coverage mapping for a completely unordered generated bag, instead of performing a separate reachability search for each of the 35,280 queue prefixes. This avoids reporting an exact 0% when the expensive per-queue fallback has unresolved/truncated searches; incomplete geometry enumeration is explicitly reported as a lower bound. For constrained/manual patterns or preloaded hold, the existing per-queue Percent search remains in use and distinguishes unresolved searches from proven failures.

The first-stage Unique layout pool is also the source for the B2B, Combo, and Quad End target-order search. Correcting the queue/bag counter pool therefore restores candidate layouts that were previously rejected before these second-stage filters could inspect alternate placement orders. Their individual special-condition checks remain in the Tetris Workout worker: B2B chain preservation, consecutive line-clear Combo, and a terminal I-piece quad on an empty board.

## 2026-12-02 row-skipping geometry follow-up

A static piece layout can contain gaps between a piece's original-frame row coordinates when an earlier line clear removes the intervening live-board row. The previous Rust candidate generator incorrectly required those rows to be contiguous before any build-up order was applied. The updated source enumerates increasing mappings of a piece's occupied row levels to original field rows, then relies on the build-up `row_map` to prove that a given operation becomes a normal contiguous placement at its position in the order. Candidate IDs distinguish such mapped placements, and the build-up search memoizes suffix orders by board, remaining candidate IDs, and row map.

The unrestricted-bag Probability path now has a coverage-only execution mode: it unions matches against the requested queue-prefix indices, avoids rendering/export and Minimal subset comparisons, and can stop once full requested coverage is proven. These changes are source-level only; the default fixture asserting 250 Unique, 130 Minimal, and 100.00% Probability is present as an ignored test but still requires a local Rust build and execution.
