@echo off
rem Makes a shortcut to lancet.exe for one server. Put this file next to
rem lancet.exe, change the lines below if you like, and double-click it.
rem The shortcut appears next to lancet.exe. Move it anywhere you like, such as
rem the desktop: it keeps working as long as lancet.exe stays where it is.
rem Once the game is installed, the shortcut takes the game's icon from icon:
rem made before that, it has a plain one, so run this again after the install.
set "name=Arknights JP"
set "args=--server jp"
set "icon=Arknights_JP\Arknights.exe"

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
    echo The shortcut has a plain icon: the game isn't installed yet.
    echo Run this again after the install for the game's icon.
    pause
)
