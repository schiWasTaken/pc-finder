# PC Finder

A local Windows interface for [Solution Finder](https://github.com/knewjade/solution-finder), with a native Fumen board editor and additional reachable-order checks for B2B, Combo, and Quad End.

PC Finder runs the solver on your computer and serves its interface from `127.0.0.1`. It is a wrapper and workflow improvement, not a replacement solver.

## Features

- Edit a starting field directly or load a Fumen code/URL.
- Search PC solutions with Solution Finder's Path command; inspect Unique and Minimal results.
- Enter the current piece, hold piece, visible queue, and 7-bag history.
- Calculate PC probability with an optional automatic-recalculation toggle.
- Search alternative reachable placement orders for B2B, Combo, and Quad End.
- Filter extended results against known pieces and exclude duplicate piece types.
- Preview placement sequences and open generated Fumens in the Japanese viewer or HardDrop.
- Save and restore board profiles.

## Requirements

- Windows 10 or 11.
- Java 8 or newer available on `PATH`.
- The bundled `solution-finder` directory, or another Solution Finder installation with `sfinder.bat` at its root.
- Internet access to load the Fumen codec and Tetris Workout reachability modules at runtime.

The archive includes `wrapper-bridge.jar` and a Solution Finder `sfinder.jar`, but it does not include a Java runtime. Java must currently be installed separately.

## Quick start

1. Extract the archive.
2. Double-click `start.bat`.
3. Open [http://127.0.0.1:8765/](http://127.0.0.1:8765/) if the browser does not open automatically.
4. If PC Finder does not detect Solution Finder, click the connection status and select the extracted directory whose root contains `sfinder.bat`.
5. Keep the command window open while using PC Finder.

For automatic first-run detection, place the extracted Solution Finder directory beside `start.bat` and `wrapper-bridge.jar`. A versioned folder name is fine; the important part is that `sfinder.bat` is at the selected directory's root.

## Using the board editor

Paste a Fumen code or URL into **Fumen code**. The selected page is shown in the editor. Paint pieces from the palette, erase with right-click or right-drag, and scroll over the board or palette to cycle the paint colour. **Revert to pasted version** restores the original pasted Fumen.

The yellow marker sets **Maximum height / lines**, which maps to Solution Finder's `--clear-line` input. The editor includes the selected page's locked operation when checking the solver's empty-cell requirement. The selected Fumen page is passed to Solution Finder using its 1-based page number.

## Queue, hold, and 7-bag input

The queue controls describe pieces known to the user:

- The five visible queue slots are entered in draw order.
- **Current piece** is prepended to the visible sequence.
- **Hold piece** initializes the solver's hold slot.
- **Pieces already used from current bag** records pieces drawn before the visible queue.
- The **Quick piece input** is seven positional characters (five queue slots, current, hold), followed by the bag-history letters. Use `-` for an empty positional slot. For example, `iolts--szj` means queue `I O L T S`, no current or hold piece, and `S Z J` already used from the current bag.

By default, the known sequence is treated as part of the current bag. Disable **All sequence in current bag** when it crosses into the next bag. The generated pattern is extended as needed for Solution Finder's `percent` command, which requires at least ten pieces in current versions. **Override pattern manually** replaces the generated pattern with Solution Finder pattern syntax; when enabled, the visible queue and bag controls no longer describe the search pattern.

## Probability

The inline **Automatic probability** toggle is off by default. Turn it on to calculate PC probability and recalculate it when the board, queue, or relevant solver settings change. With it off, no probability searches are started in the background; switching it off also requests cancellation of an in-progress automatic calculation.

Probability is based on the current Solution Finder pattern and the bag history entered. It is not a universal chance for every possible queue. The extended B2B, Combo, and Quad End cards display the PC-layout probability of their source target; this is not the conditional probability of obtaining that particular reordered placement sequence from the entered queue.

## Search types

### Path

Solution Finder's Path command generates PC solutions from the selected field and input pattern. PC Finder displays the Unique and Minimal result groups. Coverage and percentages are taken from the checked queue pattern set; they describe the share of those checked queues covered by a solution, not all possible future queues.

### B2B, Combo, and Quad End

These tabs use a two-stage search:

1. Solution Finder Path generates the candidate PC target layouts using the entered field and pattern.
2. Tetris Workout checks reachable placements and searches alternative lock orders using each target's piece multiset.

The extended search uses TETR.IO-style SRS+ reachability, including 180-degree rotations, T-spin detection, and non-T immobility-based all-spin detection. Combo requires at least one line clear and then a line clear on every remaining lock. B2B requires a qualifying uninterrupted sequence of difficult clears. Quad End requires the final placement to be an I that clears four lines and leaves the board empty.

The extended search is bounded by a 100-second global budget and 6,000 memoized states per target. A target that times out is unresolved, not a confirmed no-match.

**Queue limitation:** Tetris Workout searches placement orders for the target's piece set; it does not simulate the original queue or all future 7-bag draws. The default **Exclude impossible sequences** post-search filter checks whether a discovered order can be supplied by the entered current piece, hold, known queue, bag history, and bag boundary. It is a compatibility filter, not a full simulation of unknown future draws. Manual pattern override bypasses this filter because the visible queue controls no longer represent the active pattern.

B2B and Quad End show a representative result per target. Combo can show multiple distinct reachable orders per target. Minimal results are a reduced set and are not guaranteed to be exhaustive.

## Result previews and Fumen links

Standard Path results animate their split Fumen pages. Extended results animate the reconstructed placement order from the reachability search. Use the result controls to step through or play/pause an animation. The **PC setup** view shows the completed target layout.

Extended results are re-encoded as their own Fumen sequence so the exported order matches the preview. Each result offers the Japanese Fumen viewer and HardDrop. The Fumen codec decodes v110/v115 and encodes v115.

## Solver settings

- **Maximum height / lines** maps to `--clear-line`.
- **Allow hold** maps to Solution Finder's hold option.
- **Drop** selects soft drop or hard drop.
- **Threads** maps to `--threads`.
- **Tree depth** is used by the probability command.

The Search panel's additional settings contain less frequently changed options.

## Architecture and runtime dependencies

- `index.html` contains the browser UI, board editor, result renderer, and Tetris Workout worker integration.
- `PcfinderServer.java` and `wrapper-bridge.jar` provide the loopback HTTP bridge and launch Solution Finder.
- `solution-finder/sfinder.jar` performs Path and probability searches.
- The `tetris-fumen` 1.1.3 module is loaded from `esm.sh` for Fumen encoding and decoding.
- Tetris Workout's `pieces.js`, `board.js`, `srs.js`, `spin.js`, and `search.js` modules are loaded from its GitHub Pages deployment for extended reachability searches.

The server binds to `127.0.0.1`, not to all network interfaces. The application needs internet access for the runtime-loaded modules; the search itself is performed locally.

## Troubleshooting

- **The page does not load:** make sure the `start.bat` command window is still open and visit `http://127.0.0.1:8765/`.
- **Java is not found:** install a 64-bit Java 8+ runtime and make sure `java` works from a new Command Prompt.
- **Solution Finder is not connected:** use the connection status to select the folder containing the root-level `sfinder.bat`.
- **The board editor cannot load Fumen:** check internet access to `esm.sh`, then reload.
- **B2B / Combo / Quad End cannot load:** check internet access to the Tetris Workout GitHub Pages host, then reload.
- **The empty-cell validation fails:** check the selected Fumen page, its locked operation, and **Maximum height / lines**. Solution Finder requires the empty-cell count in that region to be a non-negative multiple of four.

## Development checks

The browser application is a single HTML file. Useful local checks include:

```powershell
# Compile with JDK 9+ while targeting Java 8 APIs and bytecode
javac --release 8 -d .\build .\PcfinderServer.java

# Check the inline browser script with Node.js after extracting it from index.html
node --check .\index.js
```

The `--release` option requires JDK 9 or newer even though it targets Java 8 APIs and bytecode. The packaged JAR should be rebuilt whenever `PcfinderServer.java` changes. Local connection settings (`pcfinder.properties`) and generated Solution Finder output are intentionally excluded from source control and release archives. The current workflow has been tested on Windows for process launching; verify the final release on a clean Windows machine before publishing.

## Licensing and third-party software

The root `LICENSE` applies to original PC Finder code only. Before publishing, replace the generic copyright-holder line with the actual person or organization that owns the PC Finder code. Third-party components retain their own licenses; see [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) and the `licenses/` directory.

The Tetris Workout modules are loaded from the upstream public deployment and are not included in this archive. No license file was visible in that repository when this project documentation was reviewed. Do not assume that public availability grants permission to redistribute or modify those modules; obtain permission from the maintainer or replace that runtime dependency before distributing a build that bundles the code.
