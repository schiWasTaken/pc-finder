# Third-party notices

The root `LICENSE` applies to original PC Finder code only. Dependencies retain their own licenses.

## Bitris

- Project: https://github.com/knewjade/bitris
- Upstream package version: `0.3.0` (fetched from the `main` branch; the exact Git commit is recorded in `rust-backend/Cargo.lock` after the first successful build)
- Source: Git dependency `https://github.com/knewjade/bitris` (not a crates.io package)
- License: MIT
- Copyright: Copyright (c) 2023 knewjade
- License text: `licenses/bitris/MIT-LICENSE.txt`

Bitris is an alpha Rust library with an unstable API. This project uses it as a board/move-generation library; PC Finder implements its own application-level Path and Probability searches.

## Rust `fumen` crate

- Package: https://crates.io/crates/fumen
- Version: `0.1.2` (pinned in `rust-backend/Cargo.toml`)
- Source: crates.io package `fumen`
- License: MIT
- Used by the Rust backend for Fumen parsing and Path result encoding.

## JavaScript `tetris-fumen`

- Project: https://github.com/knewjade/tetris-fumen
- Runtime package: `tetris-fumen@1.1.3`, loaded from `https://esm.sh/`
- Source: https://github.com/knewjade/tetris-fumen; loaded at runtime from `https://esm.sh/`
- License: MIT
- Copyright: Copyright (c) 2019
- License text: `licenses/tetris-fumen/MIT-LICENSE.txt`

The browser module is loaded at runtime rather than bundled in this archive.

## Tetris Workout mechanics reference

- Project: https://github.com/AndrewEmets/TetrisWorkout
- Reference modules reviewed during the native Rust implementation: `pieces.js`, `board.js`, `srs.js`, `spin.js`, and `search.js`.

The current PC Finder build does **not** fetch, bundle, or redistribute those JavaScript modules. `rust-backend/src/extended_search.rs` is a native Rust implementation of the documented board, SRS+, reachability, spin-classification, and path-reconstruction behavior needed by this application. No upstream JavaScript source is included. No license file was visible in the upstream repository root when this notice was checked (2026-12-02); public availability alone should not be interpreted as permission to redistribute its code or assets. This notice is an attribution of the mechanics reference, not a claim that the upstream project endorses PC Finder.

## Rust dependency graph

The Rust backend also uses Axum, Tokio, Rayon, Serde, directories, open, and UUID, plus their transitive dependencies. Their license metadata is published through crates.io and is included with their respective source distributions. The release maintainer should generate an updated third-party license inventory from the committed `Cargo.lock` before publishing prebuilt binaries.
