@echo off
setlocal
cd /d "%~dp0"
where java >nul 2>nul
if errorlevel 1 (
  echo Java was not found. Install Java 8 or newer, then run this file again.
  echo Solution Finder itself also requires Java.
  pause
  exit /b 1
)
echo Starting PC Finder local wrapper...
echo A browser tab will open automatically. Keep this window open while using PC Finder.
java -jar "%~dp0wrapper-bridge.jar"
if errorlevel 1 (
  echo.
  echo The local wrapper stopped with an error.
  pause
)
endlocal
