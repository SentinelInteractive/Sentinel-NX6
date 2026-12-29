@echo off
rem Starts the game as an Xbox Series X (more memory and detail).
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0bin\launch.ps1" -Console series-x %*
if errorlevel 1 pause
