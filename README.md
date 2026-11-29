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

The yellow horizontal marker shows the number of bottom rows included by **Maximum height / lines**. Drag its handle or edit the number to change the `--clear-line` value used by Solution Finder. PC Finder counts empty cells inside this highlighted region and warns when that count is not divisible by four. This is a warning rather than a hard block, so the user can still experiment with unusual fields.

Solver results use the same native 10-column board renderer. It displays the final page of each result Fumen, with that page's active operation drawn separately. **Open Fumen** remains available as an external fallback. The previous v5 proxy that rewrote the official Fumen viewer's HTML/CSS has been removed. **View results** is always available, including while a search is running, and reopens the result modal without recalculating. While a solver process is running, **Abort search** requests termination of the active Solution Finder process tree.

Fumen encoding and decoding use the MIT-licensed `tetris-fumen` package, loaded as an ES module from `esm.sh`. An internet connection is therefore required for the codec. The visible grid covers the 10x23 play area; the library's optional garbage row at y=-1 is not exposed as an editable row.

## Queue and 7-bag

- The five queue slots are optional and entered in draw order.
- The optional Current piece is prepended to the known sequence.
- The optional Hold piece initializes Solution Finder's hold slot.
- Current-bag history marks pieces already drawn before the visible queue.
- By default, the known sequence is treated as part of the current bag. Disable that option when it crosses into the next bag.
- Next-bag pieces defaults to 3. The wrapper extends the pattern when required by Solution Finder's 10-piece minimum for `percent`.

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

Path search writes Unique and Minimal HTML output to the Solution Finder installation. PC Finder parses the Japanese/English no-line-erasure and with-line-erasure groups and renders them as separate result sections. Within each section, solutions are sorted by reported coverage (highest first). The percentage is the share of checked queue sequences that the solution covers (`cov%`); the bracketed count is the number covered (`cov#`). When the HTML includes the number of checked input sequences, each card shows `covered / checked` as well as a percentage bar. This is queue coverage, not a guarantee about an arbitrary queue outside the checked pattern pool.

The optional B2B enhancement is not part of this wrapper build. Solution Finder exposes a separate `cover` command with a documented `b2b` mode, but that command is not a drop-in replacement for the current `path` search. The documented B2B condition accepts Tetris or T-spin clears and rejects other line clears. Matching TETR.IO's All-spinplus eligibility would also require checking its spin-detection and kick rules against the solver's available drop/kick model before presenting those results as equivalent.

## Troubleshooting

- If the local bridge is unavailable, check that the `start.bat` command window is still open.
- If the Fumen grid editor says the codec could not load, check the internet connection and reload the page.
- If a result cannot be decoded locally, use **Open Fumen** on that result.
- The solver's full console output and run details are available in the results popup.

## Preview regression note

The v5 `/api/fumen-preview` handler fetched the official Fumen viewer page and rewrote its HTML by injecting a `<base>` element and positional CSS selectors that hid most of the viewer's DOM. v1 loaded the official viewer directly in an iframe and did not rewrite its DOM. The v5 crop depended on the viewer's internal table structure and changed the rendering environment; that is the source-level regression removed here. Result boards are now drawn in the wrapper instead of extracting or cropping the viewer's DOM.

## Verification and known limits

- The updated UI was exercised in Chromium with a deterministic test double that mimics the real Fumen library's copy-on-access `Page.field` behavior. The regression harness covers the single Fumen textbox and immutable revert snapshot, persistent field edits, drag paint/right-drag erase, right-click erase, palette/board wheel cycling, piece-picker wheel cycling, all 230 board cells, the draggable height marker, empty-cell divisibility warnings, Japanese line-clear grouping, coverage sorting/count display, always-available results modal, and the Abort UI flow.
- The Java bridge compiles against Java 8 APIs. The cancellation code uses Windows `taskkill.exe /T` to terminate the PowerShell process tree, which should include the launched batch/Java solver. Actual process-tree termination still needs validation on a Windows machine with a real Solution Finder installation; the local test environment is Linux and does not run that Windows process tree.
- The actual `tetris-fumen` package was not fetched into this build environment. Therefore the Playwright test validates UI logic and the known copy-on-access behavior, not a fresh upstream binary Fumen round trip. The app loads version 1.1.3 from `esm.sh`, so the codec requires an internet connection.
- No Solution Finder installation or generated path HTML from the user's Windows setup was available in this environment. Result parsing was tested against the official documented HTML shape and the Japanese headings from the supplied example; a real local solver run remains the final integration check.
- B2B mode and TETR.IO All-spinplus-specific spin recognition are not implemented in this build. The current wrapper still uses Solution Finder's `path` and `percent` commands.
