@echo off
rem Starts the game as an Xbox Series S (for cards with less memory).
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0bin\launch.ps1" -Console series-s %*
if errorlevel 1 pause
