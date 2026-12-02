# Compiler fixes — 2026-12-01

Applied to `rust-backend/src/solver.rs`:

1. `run_percent` now names its drop-mode parameter `hard_drop`, because the diagnostic output formats that value.
2. `GeometrySearch::find_build_orders` initializes its local `mapping_valid` flag to `true`. Its `row_map` argument is the current authoritative mapping; missing original rows are detected while mapping each operation's cells.
3. `collect_valid_build_orders` does the same. The `row_map_valid` propagation flag remains intact in `SearchContext::try_piece`, where it is part of the ordinary queue-search state.

These changes address the three E0425 diagnostics from the Windows build log. This environment does not have `cargo` or `rustc`, so the corrected package has not been compiled here. Run `cargo test` and `cargo build --release` from `rust-backend` to verify it on the Windows machine.

4. `collect_valid_build_orders::recurse` now receives the board `height` as an explicit parameter. A nested Rust `fn` item cannot capture variables from its enclosing function, so the previous reference to the outer `height` caused E0434. The value is passed unchanged through recursive calls and the initial call.
