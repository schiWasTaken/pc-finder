# Third-party notices

The root `LICENSE` applies to original PC Finder code only. The components below retain their own terms.

## Solution Finder

- Project: https://github.com/knewjade/solution-finder
- License: MIT
- Copyright: Copyright (c) 2020 knewjade
- License text: `licenses/solution-finder/MIT-LICENSE.txt`

The bundled `solution-finder/sfinder.jar` also contains Apache Commons CLI. Its Apache License 2.0 text and notice are provided at:

- `licenses/solution-finder/Apache-2.0-LICENSE.txt`
- `licenses/solution-finder/Apache-2.0-NOTICE.txt`

The JAR itself also carries these files in `META-INF/`.

## tetris-fumen

- Project: https://github.com/knewjade/tetris-fumen
- Runtime package: `tetris-fumen@1.1.3`, loaded from `https://esm.sh/`
- License: MIT
- Copyright: Copyright (c) 2019
- License text: `licenses/tetris-fumen/MIT-LICENSE.txt`

This package is loaded at runtime and is not bundled as a standalone dependency in this archive.

## Tetris Workout

- Project: https://github.com/AndrewEmets/TetrisWorkout
- Runtime modules: `pieces.js`, `board.js`, `srs.js`, `spin.js`, and `search.js`, loaded from the project's GitHub Pages deployment.

No license file was visible in the upstream repository root when this notice was prepared (2026-12-01). PC Finder does not bundle those source files. Public availability should not be interpreted as a license to copy, modify, or redistribute them. Contact the upstream maintainer for permission or replace the dependency before bundling those modules.
