# Rust solver implementation status

This is an experimental implementation pass. The Java Solution Finder reference jar was used to establish expected results, but is deliberately not included in this project archive.

## Implemented in this pass

### Path

- Geometry-first exact-cover search over the selected 10-column clear-line region, rather than one independent search per queue.
- Separate build-up traversal that reorders the completed geometric operations, tracks row shifts caused by line clears, and checks reachable placements.
- `ValidPiecesPool`-style forward hold expansion, `validPieces` filtering, `ReverseOrderLookUp`-style reverse mapping, wildcard expansion, and intersection with the allowed queue set.
- Unique results plus maximal queue-coverage Minimal selection.
- Separate Unique and Minimal HTML output files and API selection.

### Probability

- Shared exact-result trie across queue workers, with exact failure entries and wildcard hold-success entries.
- Hold-success expansion follows `OrderLookup.reverseBlocks`; the terminal held-piece value is translated to Solution Finder's `lastHold` convention before selecting reverse depth.
- No-hold successes run a separate reachable build-up pass and cache all derived build-order sequences, corresponding to the role of `BuildUpStream`.
- The underlying per-queue Bitris checker is still an independent implementation of `Candidate` / `SimpleSearcherCore`.

## Reference fixtures

The Java 1.43 reference values are recorded in `RUST-MIGRATION-NOTES.md`. In particular, the Path fixture expects 250 Unique and 130 Minimal paths; the Percent fixture expects 35,280 / 35,280 successful deduplicated queues.

## Verification status

Inline Rust regression tests cover hold-order transforms, forward/reverse lookup agreement on short queues, terminal hold-state translation, static-operation extraction, no-hold build-order reuse, and Fumen output. They have **not been compiled or run in this environment** because `rustc`, `cargo`, and `rustfmt` are unavailable here. Do not treat this archive as a verified build.

The follow-up compiler-fix package also corrects three unresolved-name diagnostics reported by a Windows Cargo build: the Percent formatter now uses its `hard_drop` argument, and the two build-order recursions initialize their local row-mapping validity instead of referring to the queue-search-only `row_map_valid` parameter. The queue-search routine still propagates that parameter as before.

On a machine with the Rust toolchain installed:

```sh
cd rust-backend
cargo test
cargo build --release
```

Then run the Java reference fixtures and compare the output counts, queue coverage, and Fumen operations. Commit the generated `Cargo.lock` before publishing.

## Known parity gaps

- The Path geometry engine is a separate exact-cover implementation, not a literal port of Java's `SeparableMino` / `ColumnField` / `PerfectPackSearcher` pipeline.
- The Bitris checker has not yet been differentially tested against Java's `Candidate` / `SimpleSearcherCore`.
- The build-up pass validates physical placements and row mappings, but has not yet been proven equivalent to every Java line-clear dependency-key edge case.
- Pattern parsing supports the syntax used by the current frontend, not the entire Solution Finder pattern language.
- Safety caps can truncate large searches; any truncated result is incomplete.

## 2026-12-01 follow-up: unrestricted queues and extended-order correctness

- Path's `ValidPiecesPool` construction now parallelizes the independent forward-hold expansions and sequence-key/index construction with Rayon. It retains the exact sequence-set semantics; it does **not** replace hold-aware queue coverage with a piece-count-only approximation.
- Path continues to use geometric packing followed by reachable build-up orders and lazy `ReverseOrderLookUp`. It does not run an independent physical search for every queue permutation. The expensive preprocessing of unrestricted patterns is now parallelized.
- The Tetris Workout second layer now skips chronological queue/hold validation entirely when there is no known current piece, visible queue piece, or preloaded hold. Used-piece history still constrains the Path pattern's available bag pieces, but it does not invent a future queue order.
- When known queue/current/hold information exists, queue feasibility is checked **inside** the placement-order DFS. The worker keeps piece-type history in its memo key so a queue-infeasible order cannot suppress a different order that reaches the same board. This lets B2B and Quad End continue looking for an alternative queue-compatible order instead of returning the first geometry-valid but queue-incompatible result.
- The B2B/Quad per-layout node budget is now 30,000 without known chronological constraints and 50,000 when known queue/hold constraints are active. The overall second-layer time budget remains 100 seconds; capped layouts remain explicitly incomplete.
- The 02 / Queue summary now counts pieces already used in the current bag, known current-bag queue entries, and a hold piece assigned to that bag. It no longer omits current-bag known pieces from the displayed known count.

These are source-level changes only. Java reference behavior was reproduced for the known-T-used fixture, and the frontend JavaScript passed `node --check`; the Rust source could not be compiled in this environment because Cargo/rustc are unavailable. The user should run `cargo test` and `cargo build --release` before treating this archive as a verified build.
