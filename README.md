# PC Finder

PC Finder is a browser-based Tetris Perfect Clear search tool. The frontend remains a single HTML application; a small local Rust server serves it and performs the first-stage Path and Probability searches. Extended B2B, Combo, and Quad End analysis remains in the browser through the Tetris Workout worker.

> **Rust backend prototype:** this is an experimental replacement, not yet a verified release. The Java/Solution Finder runtime has been removed from this package, but the Rust solver is not yet a complete or numerically verified replacement. Run the Rust tests and compare the reference corpus before relying on its results. See [RUST-MIGRATION-NOTES.md](RUST-MIGRATION-NOTES.md).

## Features

- Edit or paste Tetris Fumen boards.
- Search reachable perfect-clear placement sequences from a field and piece pattern.
- Calculate a queue-pattern PC success percentage and prefix tree.
- Model current piece, initial hold, ordinary hold use, known queue pieces, and 7-bag-generated patterns.
- Inspect Path results as Fumen, grouped by whether a line clear occurs during the construction sequence.
- Run B2B, Combo, and Quad End target-layout checks with the existing Tetris Workout worker.
- Apply known piece, hold, queue, and bag constraints automatically during extended placement-order search whenever those inputs are available; no separate queue-exclusion toggle is needed.
- Skip chronological queue checking when no current, queue, or hold piece is known; used-piece history still constrains the available bag.
- Save and restore board profiles.

## Requirements

### Running a development checkout

- Stable Rust toolchain and Cargo, installed with [rustup](https://rustup.rs/).
- A modern browser.
- Internet access for the frontend's runtime-loaded Tetris Workout and JavaScript Fumen modules.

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

Both **Unique** and **Minimal** HTML result layers are generated. Minimal keeps layouts whose supported queue-sequence sets are not covered by another layout's set. This follows the purpose of Solution Finder's `Selector`, but the current packer is an independent exact-cover implementation—not a literal port of the upstream `SeparableMinos` / `ColumnField` / `PerfectPackSearcher` internals. It currently requires the entire field to fit inside the selected 1–10 row region. Exact parity with Solution Finder has not yet been demonstrated.

### Probability

The Rust Probability implementation tests each distinct generated queue prefix with a reachability DFS and reports successful queues divided by tested unique queues. It shares exact failures and expands successful no-hold results through reachable build orders; successful hold results are expanded with Solution Finder's reverse hold-order lookup and wildcard slot. It also displays a prefix success tree. The Bitris checker is still independent of Java's `SimpleSearcherCore` / `Candidate` and has not yet passed numerical parity tests against Solution Finder across a representative corpus.

### Reachability rules

The backend uses Bitris 0.3.0 with SRS movement rules. Bitris documents that its SRS kick table does not support 180-degree rotation. Therefore, this backend does not reproduce Solution Finder's `Softdrop180` mode or Tetris Workout's SRS+ 180-degree behavior. The frontend's extended Tetris Workout checks still use their own runtime-loaded worker implementation and are not replaced by Bitris.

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

- `index.html` — existing browser UI, board editor, result renderer, Fumen integration, and Tetris Workout worker.
- `rust-backend/src/main.rs` — cross-platform loopback HTTP server, profile storage, output storage, request cancellation, and launcher integration.
- `rust-backend/src/solver.rs` — Fumen input parsing, queue-pattern expansion, geometry-first Path packing, build-up/reachability validation, Probability search, and Fumen export.
- `rust-backend/Cargo.toml` — Rust dependencies, including Bitris 0.3.0 fetched from its upstream Git repository and Fumen 0.1.2 from crates.io.
- `start.bat` / `start.sh` — native Windows and Unix-like launchers.

The backend retains the frontend's API routes: `/api/config`, `/api/profiles`, `/api/setup`, `/api/run`, `/api/cancel`, `/api/output`, and `/api/open-output`. The Rust server serves `index.html` directly from the application directory. User profiles and run outputs are stored in the operating system's application-data directory rather than beside the executable.

Tetris Workout modules and the browser-side `tetris-fumen` module are still loaded from their upstream runtime hosts. An internet connection is therefore needed for those frontend features. The Rust `fumen` crate is used by the backend for parsing and Path Fumen export.

## Development notes

Read [RUST-MIGRATION-NOTES.md](RUST-MIGRATION-NOTES.md) for the Java-source behavior studied, reference outputs, and compatibility gaps. [RUST-IMPLEMENTATION-STATUS.md](RUST-IMPLEMENTATION-STATUS.md) lists what this pass implements and what remains unverified. [PERFORMANCE-NOTES.md](PERFORMANCE-NOTES.md) records the hot-path optimizations and current regression targets.

Performance work targets the default `*p7, *p3` workload: direct integer hold-order enumeration into a compact reversed-base-7 bitset, single-flight shared Path/Probability pool caching, and shared Tetris Workout reachability across target layouts. The extended-search worker now avoids per-node async recursion, shares queue-prefix checks across layouts, uses occupancy-only memo/cache keys, and reuses per-state scratch buffers; see [EXTENDED-SEARCH-OPTIMIZATION.md](EXTENDED-SEARCH-OPTIMIZATION.md). The next major compatibility task remains differential testing of the Bitris queue checker against Solution Finder's `Candidate` / `SimpleSearcherCore`. Path also needs differential testing against the Java geometry packer, especially for edge cases involving field height, line-clear dependencies, and unusual piece placements.

## Troubleshooting

- **The browser cannot connect:** make sure the backend process is still running and visit `http://127.0.0.1:8765/`.
- **Cargo is not found:** install stable Rust with rustup, restart the terminal, and check `cargo --version`.
- **Bitris cannot be resolved:** make sure the machine can access `https://github.com/knewjade/bitris`; Bitris is a Git dependency, not a crates.io package. The manifest fetches its `main` branch and Cargo records the resolved commit in `Cargo.lock`.
- **The port is already in use:** close any previous PC Finder backend process before launching another instance.
- **Fumen or extended searches fail to load:** check internet access to the Fumen and Tetris Workout runtime hosts, then reload the browser.
- **A search reports a safety-limit warning:** narrow the input pattern, lower the search depth if applicable, or treat the results as partial.
- **A result differs from the old Java version:** consult the compatibility notes; exact Java/Rust solver parity is not yet established.

## Licensing

The root [MIT License](LICENSE) applies to original PC Finder code only. Rust and frontend dependencies retain their own licenses; see [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) and the `licenses/` directory.

The Tetris Workout modules are loaded from the upstream public deployment and are not bundled here. No license file was visible in that repository when this documentation was reviewed. Public availability does not itself grant redistribution rights; obtain clarification from the maintainer before redistributing those modules or bundling them into an offline package.


### B2B and extended-search behavior

The extended B2B filter follows the TETR.IO All-Spin criterion used by PC Finder: a difficult clear is a quad or a spin clear (including non-T All-Spins). A Perfect Clear by itself does not make an ordinary single, double, or triple a difficult clear. Every line clear in a preserved sequence must qualify; ordinary clears are rejected even before the first difficult clear, matching Java continuous-cover semantics.

The Java `B2BContinuousCover` reference is narrower: its bytecode explicitly accepts T-piece clears validated by `SpinChecker`, and I-piece quads; other piece types do not qualify. PC Finder intentionally extends the same continuous-clear rule to TETR.IO All-Spin, allowing any piece whose placement is classified as a spin.
