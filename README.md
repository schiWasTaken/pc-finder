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

Path search writes Unique and Minimal HTML output to the Solution Finder installation. PC Finder requests `--split yes`, so each placement is represented page-by-page in the result Fumen. This lets the UI replay placements and calculate the filters below without changing the solver's path enumeration. PC Finder parses the Japanese/English no-line-erasure and with-line-erasure groups and renders them as separate result sections. Within each section, solutions are sorted by reported coverage (highest first). The percentage is the share of checked queue sequences that the solution covers (`cov%`); the bracketed count is the number covered (`cov#`). When the HTML includes the number of checked input sequences, each card shows `covered / checked` as well as a percentage bar. This is queue coverage, not a guarantee about an arbitrary queue outside the checked pattern pool.

### Solution filters

- **B2B-preserving** assumes the player already has a B2B chain to maintain. TETR.IO's difficult clears include quads, T-spins, and All-Spins when enabled; All-Mini+ recognises immobile spins for non-T pieces and immobile T spins as minis. The filter treats a line clear as difficult if it is a quad, a detected spin, or a Perfect Clear. A Single/Double/Triple without spin breaks an existing chain. The browser infers spin eligibility from each Fumen placement and its preceding field using All-Mini+ immobility and T-spin corner evidence. This is deliberately conservative: when the Fumen does not preserve enough input history to distinguish a possible spin from an ordinary placement, the filter prefers retaining the result over falsely rejecting a valid B2B path. It is not a full TETR.IO SRS+ input simulation and may therefore admit some placements that would need separate in-game verification.
- **Combo-preserving** means that after the first line clear in the sequence, every subsequent placed piece also clears at least one line. The Solution Finder `ren` command is a separate search for ways to continue a combo from a field; it is not a post-filter for the Path results already generated. Replaying the split Fumen is the direct way to check the combo property for each existing solution.
- **Ends with I-piece quad** requires the final placement to be an I-piece that clears exactly four lines.
- **Exclude duplicate piece types** rejects a result if any piece type appears more than once anywhere in that result's placement sequence. This is a whole-sequence check, including sequences that extend across a bag boundary.

The wrapper does not impose a separate first-piece heuristic: Solution Finder's queue/hold-aware search is authoritative, and the browser filters only the resulting placement properties. When B2B is the only active filter, a Fumen that cannot be replayed reliably is retained but counted as **not analyzable**, avoiding a false negative from the browser heuristic; if another filter is also active, that result is excluded because the additional property cannot be checked. Uncheck the filters to restore all original results. `--split yes` is documented as making the solve Fumen mino-by-mino. Solution Finder's separate `cover` search has B2B-related modes/parameters, but it is not a replacement for Path's list of perfect-clear placement paths, and its documented spin/drop options do not by themselves guarantee compatibility with TETR.IO All-Mini+ / SRS+.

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

- The updated UI was exercised in Chromium with a deterministic test double that mimics the real Fumen library's copy-on-access `Page.field` behavior. The regression harness covers the single Fumen textbox and immutable revert snapshot, persistent field edits, drag paint/right-drag erase, right-click erase, palette/board wheel cycling, piece-picker wheel cycling, all 230 board cells, the draggable height marker, empty-cell divisibility warnings, Japanese line-clear grouping, coverage sorting/count display, always-available results modal, and the Abort UI flow.
- The Java bridge compiles against Java 8 APIs. The cancellation code uses Windows `taskkill.exe /T` to terminate the PowerShell process tree, which should include the launched batch/Java solver. Actual process-tree termination still needs validation on a Windows machine with a real Solution Finder installation; the local test environment is Linux and does not run that Windows process tree.
- The actual `tetris-fumen` package was not fetched into this build environment. Therefore the Playwright test validates UI logic and the known copy-on-access behavior, not a fresh upstream binary Fumen round trip. The app loads version 1.1.3 from `esm.sh`, so the codec requires an internet connection.
- No Solution Finder installation or generated path HTML from the user's Windows setup was available in this environment. Result parsing was tested against the official documented HTML shape and the Japanese headings from the supplied example; a real local solver run remains the final integration check.
- B2B, combo, and final-I-quad filtering are implemented in the browser over split Path Fumens. B2B spin recognition is an approximation for TETR.IO All-Mini+/All-Spin: it uses a permissive immobility/T-spin-corner heuristic because a Fumen does not preserve the complete input path. It may retain ambiguous candidates rather than reject a potentially valid spin. When B2B is the only filter, unanalysable Fumens are retained and explicitly counted rather than treated as definite failures. The current Drop selector offers softdrop and harddrop; Solution Finder also documents a separate `--drop 180` mode, which is not exposed by this UI yet.
