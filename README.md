# PC Finder — Solution Finder wrapper

A local Windows interface for an existing Solution Finder installation.

## Requirements

- Windows 10 or 11
- Java 8 or newer (the wrapper bridge and the current Solution Finder engine are Java-based)
- An extracted Solution Finder folder containing `sfinder.bat` at its root (the `starter` subfolder contains helper scripts)
- Internet access for the `tetris-fumen` ES module used by the native editor and result renderer

## Start

1. Extract this folder.
2. Double-click `start.bat`.
3. Open `http://127.0.0.1:8765/` if the browser does not open automatically.
4. If Solution Finder is not detected automatically, choose the extracted folder containing the root-level `sfinder.bat` once. The Fumen editor remains usable even before this solver setup is complete.

For automatic first-run setup, package the extracted Solution Finder directory
inside this app directory, beside `start.bat` and `wrapper-bridge.jar`. The
expected layout is `Solution-Finder\sfinder.bat`, `Solution-Finder\sfinder.jar`,
and `Solution-Finder\starter\` (which contains helper batch files such as
`run-perfect-percent.bat`). The wrapper checks its own directory and its
immediate child directories for the root-level `sfinder.bat`, then saves the
working directory in `pcfinder.properties`. It does not mistake scripts inside
`starter` for the main launcher. The folder can have a versioned name.

Keep the command window open while using the wrapper.

## Board editor and previews

The starting-field editor is native to PC Finder. Paste a v115 Fumen code or URL into the single **Fumen code** textbox; the board loads automatically. The textbox always shows the current code that will be sent to Solution Finder. The originally pasted Fumen is kept as an internal snapshot, and **Revert to pasted version** restores it after edits. Pasting a different Fumen establishes a new snapshot.

Choose a piece colour in the compact palette, then click or drag across the board to paint. Right-click or right-drag to erase. Scroll over the board or palette to cycle the active paint colour. The editor changes only the selected page's settled field; its active operation is shown with an independent outline so it does not hide edits to settled cells. Other pages, comments, operations, and page flags remain in the decoded page list and are passed back to the encoder.

The yellow horizontal marker shows the number of bottom rows included by **Maximum height / lines**. Drag its handle or edit the number to change the `--clear-line` value used by Solution Finder. The handle sits outside the grid so it does not cover cells. PC Finder mirrors Solution Finder's input check: `clearLines × 10 − total field blocks`, including the selected page's locked Fumen operation. The resulting empty-cell count must be a non-negative multiple of four; the wrapper blocks a run before launching Solution Finder when it is not. The editor passes the selected Fumen page to Solution Finder (`--page`, 1-based). A Fumen page's field is the board before its operation, and Solution Finder includes the page's locked operation when loading that page.

Solver results use the same native 10-column board renderer. Each result card shows two boards: **Placement steps** animates through the split Fumen pages, with Previous, Play/Pause, and Next controls; **PC setup** shows all pieces together in their original pre-clear row positions. This overview is not simply the final animation page: rows cleared during the sequence are restored to show the completed setup. The animation pauses while the results modal is closed. **Open Fumen** remains available as an external fallback. The previous v5 proxy that rewrote the official Fumen viewer's HTML/CSS has been removed. **View results** is always available, including while a search is running, and reopens the result modal without recalculating. While a solver process is running, **Abort search** requests termination of the active Solution Finder process tree.

Fumen encoding and decoding use the MIT-licensed `tetris-fumen` package, loaded as an ES module from `esm.sh`. An internet connection is therefore required for the codec. The visible grid covers the 10x23 play area; the library's optional garbage row at y=-1 is not exposed as an editable row.

## Queue and 7-bag

- The five queue slots are optional and entered in draw order.
- The optional Current piece is prepended to the known sequence.
- The optional Hold piece initializes Solution Finder's hold slot.
- **Pieces already used from current bag** marks pieces already drawn before the visible queue.
- The **Quick piece input** uses seven positional characters (five visible queue slots, current piece, hold), followed by the compact set of bag-history letters. Hyphens leave positional slots blank. For example, `iolts--szj` means visible queue `I O L T S`, no current/hold piece, and `S Z J` already used from the current bag; `-----so` means no visible queue, current `S`, and hold `O`. When bag history is present, all seven positions are retained: a history-only `Z` is `-------z`, which cannot be confused with a visible queue `Z` (`z`).
- **Clear** resets the Queue section to its defaults.
- By default, the known sequence is treated as part of the current bag. Disable that option when it crosses into the next bag.
- Next-bag pieces defaults to 3. The wrapper extends the pattern when required by Solution Finder's 10-piece minimum for `percent`. Enable **Override pattern manually** to replace the generated pattern with Solution Finder pattern syntax; enter one pattern per line, and use `#` comment lines as needed. In manual mode, the generated queue/bag settings are ignored for the search pattern.

The probability calculation is only as accurate as the bag history entered.

## Solver and Java dependency

The wrapper invokes the root-level `sfinder.bat` for both `path` and `percent`, with the working directory set to the Solution Finder root. This intentionally preserves the established Java solver's path enumeration, perfect-clear search, hold behavior, queue-pattern handling, and bag-probability calculation.

The author's `sfinder-cpp` repository is not currently a feature-complete drop-in replacement. Its public entry point is a hard-coded sample/benchmark executable, and its `PerfectFinder::run` returns one `Solution` path rather than the Java tool's full path-result set. The C++ library contains an SRS move generator and hold-related search state, but the repository does not provide the Java CLI's command set, a probability command, a bag-probability interface, or a stable JSON protocol. Replacing the Java engine with it would remove functionality. The current release therefore still requires Java; a bundled private runtime or a properly parity-tested native port is a separate follow-up.

## Solver settings and results

- The board-side **Maximum height / lines** control maps to `--clear-line`.
- Allow hold maps to `--hold use` or `--hold avoid`.
- Drop selects softdrop or harddrop.
- Threads maps to `--threads`.
- Tree depth is used by `percent --tree-depth`.

Path search writes Unique and Minimal HTML output to the Solution Finder installation. PC Finder requests `--split yes`, so each placement is represented page-by-page in the result Fumen. PC Finder parses the Japanese/English no-line-erasure and with-line-erasure groups and renders them as separate result sections. Within each section, solutions are sorted by reported coverage (highest first). The percentage is the share of checked queue sequences that the solution covers (`cov%`); the bracketed count is the number covered (`cov#`). When the HTML includes the number of checked input sequences, each card shows `covered / checked` as well as a percentage bar. This is queue coverage, not a guarantee about an arbitrary queue outside the checked pattern pool.

### Extended order searches

The Search settings include three optional toggles, all off by default: **Preserve B2B**, **Preserve combo**, and **End with I-piece quad**. After the normal Path search finishes, PC Finder asynchronously checks each candidate Fumen in the broader **Unique** output using Solution Finder's `cover` command. The dedicated **B2B**, **Combo**, and **Last I-quad** tabs appear beside Minimal and Unique; every successful queue order reported by Cover is listed. While a search is active, each tab shows a spinner and progress (`layouts checked / total`, plus the number of piece orders evaluated). The main results remain usable while these checks continue.

- **B2B** uses `cover --mode b2b`, which checks queue permutations against a prescribed target arrangement under Solution Finder's continuous-B2B rule.
- **Last I-quad** uses `cover --mode tetris-end`, which checks for an arrangement ending in a Tetris (a four-line clear requires the I piece in standard tetromino geometry).
- **Combo** uses `cover --mode normal` to enumerate feasible queue orders, then replays the corresponding placement operations with the Fumen codec. A Combo result is added only when the reordered operations replay legally, still produce a perfect clear, and continue clearing lines after the first clear. This is deliberately conservative: a different valid arrangement that requires moving pieces to new coordinates rather than reordering the recorded operations may not be reconstructed.

`cover` reports feasible queue orders but does not emit a new animation Fumen for each order. For the first few successful orders of each target, PC Finder attempts to rebuild and validate a reordered animation. Other B2B / Last I-quad orders show the verified target PC layout as a static overview and display the exact queue order. A reordered animation is never shown unless every piece can legally lock and the replay satisfies the required condition. PC Finder does not reuse the original animation while claiming it represents a different order.

### Filter

The **Filter** menu currently contains **Exclude duplicate piece types**. This depends on the piece multiset rather than chronological order, so it is suitable as a post-search check on Unique results. The Minimal set remains a reduced view and is not guaranteed to be exhaustive.

Extended searches can recover alternative queue orders for layouts already present in Unique, but they cannot discover a different target layout that the original Path search never returned. The official Path documentation describes Unique and Minimal as output-reduction layers and warns that Minimal is not a strictly exhaustive minimum set. See [Path command](https://solution-finder.readthedocs.io/en/latest/contents/path/main.html), [Cover command](https://solution-finder.readthedocs.io/en/latest/contents/cover/main.html), and [REN command](https://solution-finder.readthedocs.io/en/latest/contents/ren/main.html). See `SEARCH-CONSTRAINTS.md` for command details and the combo replay limitation.

### Movement-step teaching aid (not implemented)

The Path Fumen records each placed piece's type, orientation, and final position, and the split output records the successive board states. It does not record the player's exact left/right, rotation, soft-drop, hold, or timing inputs. A later teaching aid could search the game-state graph under a chosen rotation system and return one valid (or shortest) input sequence for each placement, then animate those moves or generate instructional Fumen pages. Such a route would be a reconstructed example, not necessarily the route the original solver used; different valid routes can reach the same locked position.

## Troubleshooting

- If the local bridge is unavailable, check that the `start.bat` command window is still open.
- If the Fumen grid editor says the codec could not load, check the internet connection and reload the page.
- If a result cannot be decoded locally, use **Open Fumen** on that result.
- If the wrapper reports that the empty-cell count is not a non-negative multiple of four, check the selected Fumen page and the locked operation drawn on that page, or adjust **Maximum height / lines**. This is a Solution Finder initialization requirement, not a B2B-filter failure.
- To include a piece already locked on a Fumen page, select that page in the editor; its locked operation is passed through to Solution Finder.
- The solver's full console output and run details are available in the results popup.

## Preview regression note

The v5 `/api/fumen-preview` handler fetched the official Fumen viewer page and rewrote its HTML by injecting a `<base>` element and positional CSS selectors that hid most of the viewer's DOM. v1 loaded the official viewer directly in an iframe and did not rewrite its DOM. The v5 crop depended on the viewer's internal table structure and changed the rendering environment; that is the source-level regression removed here. Result boards are now drawn in the wrapper instead of extracting or cropping the viewer's DOM.

## Verification and known limits

- The inline application JavaScript passes `node --check`. The Java bridge compiles with `javac --release 8`, and the rebuilt JAR was started locally to confirm that it serves the application HTML over its localhost HTTP endpoint.
- The bundled Solution Finder 1.43 JAR was exercised directly for `cover --mode b2b`, `cover --mode normal`, and `cover --mode tetris-end` with both inline and file-based patterns. The B2B and final-Tetris modes each returned 320 successful orders out of 5,040 for the sample target; normal Cover returned 960. These are sample-specific, not expected constants.
- The actual `tetris-fumen` package is loaded from `esm.sh` at runtime and was not fetched into this build environment. The local build therefore does not include a fresh real-library browser round-trip test for the new alternative-order previews. The codec still requires an internet connection.
- The Windows `sfinder.bat` / PowerShell execution path was not run here. The direct JAR tests validate Solution Finder command behavior, but the final end-to-end check should be performed with the user's configured Windows installation.
- Combo search is deliberately conservative. The wrapper confirms queue feasibility with `cover --mode normal`, then only displays a Combo result when the existing placement pages can be replayed in that order and the resulting Fumen still clears the board while maintaining the combo. It can miss alternate layouts requiring new placement coordinates, but it will not present an unverified order as a combo-preserving result.

## Extended path checks (v4.3)

Extended checks are seeded immediately from the existing Unique output, then PC Finder reruns Solution Finder `path --format csv --key pattern` against the same saved field, page, pattern, hold, drop, clear-line, and thread settings. The CSV's pattern-keyed rows associate incoming queues with the corresponding placement Fumens; the wrapper replays those Fumens in chronological operation order rather than treating queue permutations as placement orders.

The extended-search console now receives live non-empty Solution Finder output lines and batch/stage diagnostics. The Abort search button also cancels the extended Path CSV process tree. See `EXTENDED-SEARCH-NOTES.md` for semantics and limitations.
