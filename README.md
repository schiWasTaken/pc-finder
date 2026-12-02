# PC Finder

PC Finder is a browser-based Tetris Perfect Clear search tool. The frontend remains a single HTML application; a small local Rust server serves it and performs the first-stage Path and Probability searches as well as the second-stage Tetris Workout B2B, Combo, and Quad End search. The extended search uses native Rust SRS+ reachability and Rayon to search independent target layouts in parallel.

> **Current implementation:** both search layers run locally in the Rust backend. The second-layer Tetris Workout engine uses native SRS+ reachability and parallel layout search. Historical parity investigations and regression details are documented in [RUST-MIGRATION-NOTES.md](RUST-MIGRATION-NOTES.md).

## Features

- Edit or paste Tetris Fumen boards.
- Search reachable perfect-clear placement sequences from a field and piece pattern.
- Calculate a queue-pattern PC success percentage and prefix tree.
- Model current piece, initial hold, ordinary hold use, known queue pieces, and 7-bag-generated patterns.
- Inspect Path results as Fumen, grouped by whether any placement before the final Perfect Clear clears a line. An always-on hidden native permutation pass checks every distinct Minimal and Unique target layout against queue/hold constraints when chronological input is known; **No line clear** means at least one compatible placement order has no line clears before the final PC placement.
- Run B2B, Combo, and Quad End target-layout checks with the native Rust Tetris Workout-compatible search engine.
- Click any solution card to inspect the retained placement-order variants for that target layout across Path, B2B, Combo, and Quad End. Variant caps are surfaced in the modal instead of silently implying the list is exhaustive.
- Minimal/Unique Path Fumens are replay-verified to end on an empty board before they are shown as Perfect Clear solutions or used as second-layer targets.
- The hidden Path classifier explores alternate placement orders for every distinct Minimal and Unique Path target. Visible B2B, Combo, and Quad End checks remain sourced from Unique targets. All completed orders preserve the Perfect Clear endpoint; when chronological input is known, each completed order is checked against current-piece, queue, bag and hold constraints. The second layer reports qualifying placement orders, not probabilities.
- Save and restore board profiles.

## Requirements

### Running a development checkout

- Stable Rust toolchain and Cargo, installed with [rustup](https://rustup.rs/).
- A modern browser.
- Internet access for the frontend's runtime-loaded JavaScript Fumen module. Tetris Workout reachability is implemented in the local Rust backend and no longer loads its JavaScript modules at runtime.

Java and PowerShell are not required. The backend is written in Rust and binds only to `127.0.0.1:8765`.

### Running a packaged release

End users do **not** need Rust or Cargo. For a minimal Windows handoff, provide the compiled `pc-finder-backend.exe` and `index.html` together; the friend can run the executable directly. The v5 `start.bat` remains a developer launcher: it builds with Cargo when Cargo is installed, otherwise it looks for `pc-finder-backend.exe` beside the script. Build one executable per operating system and CPU target; a Windows executable cannot be used on Linux or macOS.

## Quick start (development)

1. Install stable Rust using [rustup](https://rustup.rs/).
2. Extract or clone the repository.
3. Run the platform launcher from the repository root:

   **Windows:** double-click `start.bat` or run it in Command Prompt.

   **Linux / macOS:**
   ```sh
   chmod +x start.sh
   ./start.sh
   ```

4. The launcher builds and starts the Rust backend with Cargo. The browser should open at [http://127.0.0.1:8765/](http://127.0.0.1:8765/).
5. Keep the terminal window open while using PC Finder. Stop the server with Ctrl+C.

The first Cargo build downloads registry dependencies and fetches Bitris directly from its GitHub repository (`https://github.com/knewjade/bitris`, `main` branch). Bitris is not published to crates.io, so it must be declared as a Git dependency. If the browser does not open automatically, visit the local address manually. An internet connection is required for the first build.

Search inputs and outputs are stored together per run under the operating system temporary directory: `%TEMP%\PCFinder\runs\<run-id>` on Windows. Each run folder contains `field.txt`, `pattern.txt`, and generated HTML/log results. Persistent board profiles remain in the normal application-data location; the solver no longer writes run inputs or results there.

## Build and test

Run these commands from the repository root:

```sh
cargo test --manifest-path rust-backend/Cargo.toml
cargo build --release --manifest-path rust-backend/Cargo.toml
```

The backend executable is created at:

- Windows: `rust-backend/target/release/pc-finder-backend.exe`
- Linux / macOS: `rust-backend/target/release/pc-finder-backend`

To test the locally built executable with the existing launcher, copy it to the repository root:

**Windows (Command Prompt):**
```bat
copy rust-backend\target\release\pc-finder-backend.exe pc-finder-backend.exe
start.bat
```

**Linux / macOS:**
```sh
cp rust-backend/target/release/pc-finder-backend ./pc-finder-backend
./start.sh
```

`start.bat` and `start.sh` prefer a compiled root-level executable. If it is absent, they run `cargo run --release` for development use. A release maintainer should build and test the executable on the corresponding target, then package it alongside the frontend and launcher. Commit the generated `rust-backend/Cargo.lock` after the first successful Cargo resolution. It records the exact Git commit fetched for Bitris as well as the registry dependency versions, so later builds do not silently move with upstream `main`. This archive does not include a generated lockfile because Cargo was unavailable in the environment where the prototype was assembled.

## Queue, hold, and pattern semantics

The visible current piece and queue are placed at the start of the generated pattern in draw order. An entered hold piece is sent separately as the initial hold-slot content; the backend removes its marker token from the draw queue and initializes the hold slot with it. Hold can then be used normally during search.

The Rust pattern parser currently supports the patterns generated by PC Finder:

- Literal pieces: `I, T, O`
- Choice sets: `[IOTS]`
- Exclusion sets: `[^I]`
- Ordered permutations: `[IOTS]p3`
- Full permutations: `[IOTS]!`
- All seven pieces: `*pN` and `*!`
- Multiple lines, comma-separated tokens, semicolon-separated alternatives, and `#` comments

This is a documented subset, not a claim of full Solution Finder pattern-language compatibility. Probability expands to the necessary depth, or one extra piece when Hold is enabled and the supplied pattern has that extra depth. Path retains up to two extra source pieces because Solution Finder's `ValidPiecesPool` uses the next token when constructing reduced hold sets. The initial-hold marker counts toward the supplied depth and is then moved into the explicit hold state.

## Search behavior and limitations

### Path

Path no longer uses queue sequences as its outer search loop. It first enumerates geometric exact covers of the empty cells in the selected 10×clear-line region, pruning against all allowed piece-count vectors at once. Each completed target layout then enters a separate build-up pass: candidate operations are translated through cleared rows, checked against Bitris' reachable placements, and explored in different chronological orders. Pattern matching reproduces Solution Finder's `ValidPiecesPool` forward hold expansion and `ReverseOrderLookUp` mapping before the layout's queue coverage is counted. These independent pattern expansions are parallelized with Rayon; Path does not run a full reachability search for every queue permutation.

Both **Unique** and **Minimal** HTML result layers are generated. **No line clear** means every placement before the final placement clears zero lines; the final placement completes the Perfect Clear. If any earlier placement clears one or more lines, the result belongs to **With line clear**. Minimal keeps layouts whose supported queue-sequence sets are not covered by another layout's set. This follows the purpose of Solution Finder's `Selector`, but the current packer is an independent exact-cover implementation—not a literal port of the upstream `SeparableMinos` / `ColumnField` / `PerfectPackSearcher` internals. It currently requires the entire field to fit inside the selected 1–10 row region. Exact parity with Solution Finder has not yet been demonstrated.

### Probability

The Rust Probability implementation tests each distinct generated queue prefix with a reachability DFS and reports successful queues divided by tested unique queues. It shares exact failures and expands successful no-hold results through reachable build orders; successful hold results are expanded with Solution Finder's reverse hold-order lookup and wildcard slot. It also displays a prefix success tree. The Bitris checker is still independent of Java's `SimpleSearcherCore` / `Candidate` and has not yet passed numerical parity tests against Solution Finder across a representative corpus.

### Reachability rules

The Path and Probability backend uses Bitris with its SRS movement rules. Bitris does not provide the 180-degree rotation rules needed by Tetris Workout, so the extended-search module implements its own SRS+ 90°/180° movement generator, including the Tetris Workout kick tables and spin classification. The native extended search uses 10×40 boards, BFS reachability from spawn, T-spin 3-corner classification (including fin-kick handling), and immobility-based All-Spin classification for other pieces. It also reconstructs the movement path for each target placement.

The extended search runs separate target layouts and separate selected filter passes (B2B, Quad End, Combo) with Rayon. Each filter has isolated DFS history, deduplication, branch ordering, and node budget, so enabling one filter cannot prune or reorder another. The passes share only thread-safe reachability and queue-feasibility caches. Reachability results are keyed by occupancy-board/piece type. The search explores alternate target placement orders without prematurely pruning partial permutations. Complete Perfect Clear orders are checked against known draw-order and hold feasibility; these results are placement-order checks, not queue/hold probabilities. The first-stage Path/Probability movement engine remains separate and uses Bitris.

### Safety limits

The current prototype deliberately bounds searches:

- At most 20 pieces required by the field.
- At most 250,000 expanded unique queue sequences.
- Probability: at most 200,000 visited states per queue search.
- Path: at most 25,000 distinct target layouts.
- At most 16 Rust worker threads.
- At most 50,000 cached board/piece move lists.

When a cap is reached, the backend prints a warning; the result must be treated as incomplete rather than as proof that no solution exists.

## Architecture

- `index.html` — browser UI, board editor, Fumen layout extraction, result renderer, previews, and Fumen integration.
- `rust-backend/src/main.rs` — cross-platform loopback HTTP server, profile/output storage, first-stage solver routes, and native Tetris Workout job start/status/cancel routes.
- `rust-backend/src/solver.rs` — Fumen input parsing, queue-pattern expansion, geometry-first Path packing, build-up/reachability validation, Probability search, and Fumen export.
- `rust-backend/src/extended_search.rs` — native Tetris Workout-compatible 10×40 SRS+ reachability, spin classification, queue/hold order feasibility, hidden Minimal/Unique queue-permutation classification, isolated B2B/Combo/Quad End DFS, Rayon layout parallelism, and movement-path reconstruction.
- `rust-backend/Cargo.toml` — Rust dependencies, including Bitris 0.3.0 fetched from its upstream Git repository and Fumen 0.1.2 from crates.io.
- `start.bat` / `start.sh` — native Windows and Unix-like launchers.

The backend retains the frontend's API routes: `/api/config`, `/api/profiles`, `/api/setup`, `/api/run`, `/api/cancel`, `/api/output`, and `/api/open-output`. The Rust server serves `index.html` directly from the application directory. Persistent board profiles use the operating system application-data directory. Run inputs and generated results are kept together in a visible per-run folder under the operating system temporary directory (`%TEMP%\PCFinder\runs\<run-id>` on Windows).

Only the browser-side `tetris-fumen` module remains loaded from an upstream runtime host. The extended Tetris Workout search itself runs locally in Rust; it no longer fetches upstream JavaScript modules or starts a browser Worker. The Rust `fumen` crate is used by the backend for parsing and Path Fumen export.

## Development notes

Read [RUST-MIGRATION-NOTES.md](RUST-MIGRATION-NOTES.md) for the Java-source behavior studied, reference outputs, and compatibility gaps. [RUST-IMPLEMENTATION-STATUS.md](RUST-IMPLEMENTATION-STATUS.md) lists what this pass implements and what remains unverified. [PERFORMANCE-NOTES.md](PERFORMANCE-NOTES.md) records the hot-path optimizations and current regression targets.

Performance work targets the default `*p7, *p3` workload: direct integer hold-order enumeration into a compact reversed-base-7 bitset, single-flight shared Path/Probability pool caching, and shared Tetris Workout reachability across target layouts. The second layer has now moved from a single browser Worker into native Rust and uses Rayon to process independent layouts concurrently; see [EXTENDED-SEARCH-OPTIMIZATION.md](EXTENDED-SEARCH-OPTIMIZATION.md). The native Tetris Workout port needs differential testing against the previous JavaScript worker on the 250-layout regression set, including result counts, spin classification, reconstructed movement paths, and queue/hold-constrained orders. Path and Probability still need their own Java-reference differential testing.

## Troubleshooting

- **The browser cannot connect:** make sure the backend process is still running and visit `http://127.0.0.1:8765/`.
- **Cargo is not found:** install stable Rust with rustup, restart the terminal, and check `cargo --version`.
- **Bitris cannot be resolved:** make sure the machine can access `https://github.com/knewjade/bitris`; Bitris is a Git dependency, not a crates.io package. The manifest fetches its `main` branch and Cargo records the resolved commit in `Cargo.lock`.
- **The port is already in use:** close any previous PC Finder backend process before launching another instance.
- **Fumen decoding fails to load:** check internet access to the JavaScript Fumen module host, then reload the browser. Tetris Workout reachability no longer depends on an external runtime host.
- **A search reports a safety-limit warning:** narrow the input pattern, lower the search depth if applicable, or treat the results as partial.
- **A result differs from the old Java version:** consult the compatibility notes; exact Java/Rust solver parity is not yet established.

## Licensing

The root [MIT License](LICENSE) applies to original PC Finder code only. Rust and frontend dependencies retain their own licenses; see [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) and the `licenses/` directory.

The upstream Tetris Workout JavaScript modules are not bundled or downloaded by this version. `extended_search.rs` is a native implementation of the movement, spin, reachability, and target-order behavior used for compatibility; it does not redistribute the upstream JavaScript source. The upstream repository's license status should be checked separately before redistributing any of its original assets or code.


### B2B and extended-search behavior

The extended B2B filter follows the TETR.IO All-Spin criterion used by PC Finder: a difficult clear is a quad or a spin clear (including non-T All-Spins). A Perfect Clear by itself does not make an ordinary single, double, or triple a difficult clear. Every line clear in a preserved sequence must qualify; ordinary clears are rejected even before the first difficult clear. B2B must maintain an uninterrupted chain of difficult clears and finish on the Unique target layout’s Perfect Clear board. The completed placement order is also checked against known queue/hold constraints.

The Java `B2BContinuousCover` reference is narrower: its bytecode explicitly accepts T-piece clears validated by `SpinChecker`, and I-piece quads; other piece types do not qualify. PC Finder intentionally extends the same continuous-clear rule to TETR.IO All-Spin, allowing any piece whose placement is classified as a spin. B2B requires every line clear in the chain to be difficult (a quad or spin clear), at least one such clear, and a final Perfect Clear endpoint. The completed piece order must also be compatible with known queue/hold information.


### Tetris Workout order validation (v12)

The native second layer explores alternate geometric placement permutations for each Unique Path target layout. It does not prune partial permutations based on queue feasibility. Once a complete order reaches the Perfect Clear endpoint, the order is checked against known current-piece, queue, bag and hold constraints. This preserves full permutation coverage while retaining queue/hold correctness. B2B, Quad End and Combo all remain Perfect-Clear-ending checks because they are evaluated from Unique Path targets. Each selected filter runs as an independent search pass, so Combo's bounded history cache and mode-specific branch ordering cannot affect B2B or Quad End results.


### Incremental second-layer results and Path classification (v14)

The hidden Path-classification pass is always enabled. It checks the union of distinct target geometries from the Minimal and Unique Path result sets. If a geometry appears in Unique, it also receives any selected visible B2B / Quad End / Combo pass; geometries that appear only in Minimal receive the hidden grouping pass only. Display filters such as no-duplicate-piece filtering do not remove layouts from the classification input. The classification is matched back to both Path tabs by Fumen code and by an order-independent static-placement signature.

A target is classified as **No line clear** when at least one queue-compatible placement permutation reaches the target Perfect Clear with zero line clears on every placement before the final PC placement. If the search is interrupted or reaches its node/time limit before proving a negative result, that layout remains unclassified rather than being assigned a false negative.

The native backend publishes each completed filter pass as soon as that pass finishes, instead of waiting for every filter for the same layout. The frontend polls result batches and renders newly-added cards while search continues. Preview animations preserve their current frame and play/pause state across those incremental renders; the shared animation timer is not reset by a result refresh.

### v17 queue and variant behavior

The native extended-search queue validator models empty-hold swaps even when the unknown active piece is the last remaining piece of a bag and the replacement draw comes from the next bag. Extended-search result cards are grouped by target layout; click a card to inspect its retained distinct placement-order variants.
