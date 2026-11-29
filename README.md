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

The starting-field editor is native to PC Finder. Paste a v115 Fumen code or URL; the grid loads automatically after the input settles, or use **Load code** to load it immediately. Select a block type and click cells to paint; hold the primary mouse button and drag across the board to paint a stroke. Choose **Erase** to clear cells. A click updates the Fumen code immediately; a drag updates the code once when the mouse button is released. Use the page selector to edit a specific page. The editor changes only that page's settled field; its active operation is rendered as a separate overlay. Other pages, comments, operations, and page flags remain in the decoded page list and are passed back to the encoder. Grid edits update only the affected cell in place; the grid is not rebuilt while editing. Cell clicks use normal browser `click` events, while drag painting uses ordinary mouse-down/over/up events without pointer capture.

Solver results use the same native 10-column board renderer. It displays the final page of each result Fumen, with that page's active operation drawn separately. **Open Fumen** remains available as an external fallback. The previous v5 proxy that rewrote the official Fumen viewer's HTML/CSS has been removed. Use **View results** in the top bar to reopen the most recent result modal after closing it; this reuses the results already loaded in the current app session and does not recalculate them.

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

## Solver settings

- Clear lines maps to `--clear-line`.
- Allow hold maps to `--hold use` or `--hold avoid`.
- Drop selects softdrop or harddrop.
- Threads maps to `--threads`.
- Tree depth is used by `percent --tree-depth`.

Path search writes Unique and Minimal HTML output to the Solution Finder installation. PC Finder extracts the Fumen links and renders native result boards in a popup.

## Troubleshooting

- If the local bridge is unavailable, check that the `start.bat` command window is still open.
- If the Fumen grid editor says the codec could not load, check the internet connection and reload the page.
- If a result cannot be decoded locally, use **Open Fumen** on that result.
- The solver's full console output and run details are available in the results popup.

## Preview regression note

The v5 `/api/fumen-preview` handler fetched the official Fumen viewer page and rewrote its HTML by injecting a `<base>` element and positional CSS selectors that hid most of the viewer's DOM. v1 loaded the official viewer directly in an iframe and did not rewrite its DOM. The v5 crop depended on the viewer's internal table structure and changed the rendering environment; that is the source-level regression removed here. Result boards are now drawn in the wrapper instead of extracting or cropping the viewer's DOM.

## Verification and known limits

- The HTML/JavaScript UI was exercised in Chromium with a deterministic test double for the `tetris-fumen` API. The regression test covered 230 editor cells, normal mouse click painting, drag painting across cells, click-time / drag-release code synchronization, palette selection, erasing, preservation of the clicked DOM node (no board rebuild during painting), and multi-page comments, flags, and active-operation preservation through the encoder call. This tests editor interaction and page plumbing, not the third-party codec's binary output.
- The Java bridge compiled against Java 8 APIs. A Java fixture test verified auto-detection of `app\solution-finder\sfinder.bat`, that `starter\run-perfect-percent.bat` is ignored as a helper, folder-picker selection of the wrapper root / Solution Finder root / `starter` path, and persistence of the correct working directory. The test did not invoke a real Windows Solution Finder installation.
- The actual `tetris-fumen` package could not be fetched into this build environment. Therefore a real known-code decode/edit/encode/decode round trip has not been independently verified here. The app still loads version 1.1.3 from `esm.sh`, so the codec requires an internet connection.
- No Solution Finder installation or Java solver outputs were included in the supplied archives. Therefore the Java-vs-C++ differential test was not possible. The app intentionally keeps the existing Java engine path and does not claim Java-free execution or a native solver replacement.
