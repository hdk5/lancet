@echo off
rem Makes a shortcut that updates and starts the game. Put this file next to
rem lancet.exe in the game's folder, change the lines below if you like, and
rem double-click it. The shortcut appears next to lancet.exe. Move it anywhere you
rem like, such as the desktop: it keeps working as long as lancet.exe stays where
rem it is. It takes the game's icon from icon, so download the game first.
rem For a game in another folder, add its --path to args and change icon to match.
set "name=Arknights"
set "args=launch"
set "icon=Arknights.exe"

set "dir=%~dp0"
if not exist "%dir%lancet.exe" (
    echo There's no lancet.exe next to this file.
    pause
    exit /b 1
)
powershell -NoProfile -Command "$s = (New-Object -ComObject WScript.Shell).CreateShortcut($env:dir + $env:name + '.lnk'); $s.TargetPath = $env:dir + 'lancet.exe'; $s.Arguments = $env:args; $s.WorkingDirectory = $env:dir; if (Test-Path -LiteralPath ($env:dir + $env:icon)) { $s.IconLocation = $env:dir + $env:icon + ',0' }; $s.Save()"
if errorlevel 1 (
    pause
    exit /b 1
)
if not exist "%dir%%icon%" (
    echo The shortcut has a plain icon: there's no %icon% here.
    echo Download the game, then run this again.
    pause
)
