@echo off
setlocal
cd /d "%~dp0"
where cargo >nul 2>nul
if not errorlevel 1 (
  echo Building and starting the PC Finder Rust backend...
  echo Cargo is available, so the current source will be rebuilt before launch.
  echo This may take longer after source or dependency changes.
  echo Your browser will open automatically. Keep this window open while using PC Finder.
  cargo run --release --manifest-path "%~dp0rust-backend\Cargo.toml"
  if errorlevel 1 (
    echo.
    echo The Rust backend stopped with an error.
    pause
  )
  goto :end
)
if exist "%~dp0pc-finder-backend.exe" (
  echo Starting the prebuilt PC Finder backend...
  echo Your browser will open automatically. Keep this window open while using PC Finder.
  "%~dp0pc-finder-backend.exe"
  goto :end
)
echo The Rust backend executable is missing and Cargo was not found.
echo Install Rust from https://rustup.rs/ or download a compiled PC Finder release.
pause
exit /b 1
:end
endlocal
