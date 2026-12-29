@echo off
rem Asks for the unpacked game folder and writes it to game-dir.txt.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0bin\launch.ps1" -Configure %*
pause
