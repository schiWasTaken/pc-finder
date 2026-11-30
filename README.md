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

The optional **B2B**, **Combo**, and **Quad End** tabs search beyond the Fumen page order shown in the initial Path results. Split Path Fumens describe target placement layouts; their page order is not guaranteed to be a reachable chronological lock order.

- **B2B** uses Solution Finder `cover --mode b2b` to test alternative incoming queues under Solution Finder's native Tetris/T-Spin B2B semantics. This differs from TETR.IO All-Spin+ classification.
- **Quad End** uses `cover --mode tetris-end` to find compatible queues that finish with a four-line clear.
- **Combo** retains the exhaustive Path CSV plus browser-side chronological replay check because Cover has no native combo mode.

Cover results show the verified target layout and representative compatible queues. For the first matching layout in each B2B or Quad End tab, the bridge also reruns Path against one Cover-confirmed queue, then matches the resulting chronological Fumen back to the exact target placement layout. When a match is found, that card shows real placement-by-placement steps; other cards remain static target-layout overviews rather than pretending their stored page order is chronological. This reconstructs a valid placement sequence, not the player's precise keypress/rotation history. Up to 24 queue examples and the exact success count are retained per layout; four examples are shown on each card. The CSV is streamed.

### Filter

The **Filter** menu currently contains **Exclude duplicate piece types**. This depends on the piece multiset rather than chronological order, so it is suitable as a post-search check on Unique results. The Minimal set remains a reduced view and is not guaranteed to be exhaustive.

B2B and Quad End search alternative queues for the target layouts in the Path **Unique** result set; they cannot invent a layout that Path did not return. Combo retains the Path CSV replay approach. The **Minimal** HTML output is a reduced set and should not be treated as exhaustive. See `SEARCH-CONSTRAINTS.md` for command details and limitations.

### Reconstructed placement steps

For the first matching result in each B2B and Quad End tab, the wrapper reruns Path with a Cover-confirmed queue and matches the resulting chronological Fumen against the target placement footprint. It then checks the actual chronological replay too: Quad End must end with an I-piece four-line clear, and B2B must contain only four-line or conservatively identified T-spin clears. When an exact layout and condition match is found, the card includes an autoplaying, step-through placement animation. Other matches remain static overviews. Fumen does not preserve the exact last rotation input, so some valid T-spin B2B paths may remain static rather than showing an uncertain animation. These are lock-by-lock placement steps, not the player's exact left/right, rotation, soft-drop, hold, or timing inputs.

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

- The v4.6 collector was tested against the bundled 250-result Path HTML: it kept the 250 individual solution links and excluded the 18 KB aggregate “All solutions” link. A synthetic HTML test also covered an anchor split across the 64 KB read boundary and the animation-candidate cap.
- Path rerun with an exact queue (`--patterns IOTSZLJ --split yes --max-layer 1`) completed against Solution Finder 1.43 and produced a one-piece-per-page Fumen. The footprint matcher passed a synthetic reordered-placement test where the I piece clears a line before another piece is placed.
- The inline application JavaScript passes `node --check`. The Java bridge compiles with `javac --release 8`, and the rebuilt JAR was started locally to confirm that it serves the application HTML over its localhost HTTP endpoint.
- The bundled Solution Finder 1.43 JAR was exercised directly against the reported target Fumen and pattern `[IOSZLJ]!, *p4`, with hold enabled and soft drop. Both `cover --mode b2b` and `cover --mode tetris-end` returned 134,400 successful orders out of 604,800 for this sample. These are sample-specific, not expected constants.
- The actual `tetris-fumen` package is loaded from `esm.sh` at runtime and was not fetched into this build environment. The local build therefore does not include a fresh real-library browser round-trip test for the new alternative-order previews. The codec still requires an internet connection.
- The Windows PowerShell-to-Java process launch was not executed in this build environment because Windows PowerShell is unavailable here. The bridge invokes `java -jar sfinder.jar` directly instead of routing long argument lists through `sfinder.bat`/`cmd.exe`; the final process-launch check should be performed on Windows.
- Combo search is deliberately conservative. It uses the exhaustive Path CSV output and only displays a Combo result when the returned placement pages pass the wrapper's combo replay check. It can miss alternatives requiring a different placement chronology or coordinates, but it will not present an unverified order as a combo-preserving result.

## Extended search implementation (v4.6)

B2B and Quad End use Solution Finder Cover against target layouts. Cover CSV files are streamed, and the bridge keeps the exact successful queue count plus up to 24 representative queue examples per matching layout. The first matching result in each B2B and Quad End tab also triggers one Path rerun using a Cover-confirmed queue. The browser compares piece types and stable placement cells (accounting for line clears), then checks the chronological replay itself: Quad End must finish with an I-piece four-line clear, while B2B must contain only Tetris or conservatively detected T-spin clears. It animates only if both the target layout and the requested chronological condition match; remaining results are static. Because Fumen omits the exact last rotation input, some valid T-spin B2B replays may not be animated. The HTML collector streams individual solution links and skips the aggregate “All solutions” link, which is not a single target layout and can be much larger than an ordinary result. Cover batches are limited to 12 layouts and to an estimated 27,000 characters of Java arguments per process. PowerShell now launches `java -jar sfinder.jar` directly with a splatted argument array instead of forwarding long arguments through `sfinder.bat` / `cmd.exe`. Combo remains a separate Path CSV and replay check.
