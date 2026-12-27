#!/bin/sh
# Starts Arknights through umu-launcher and GE-Proton, which umu downloads and
# keeps up to date by itself.
# Run ./lancet init in the game's folder, then put this next to lancet there and make
# it executable: chmod +x arknights-ge-proton.sh
# Arguments go to lancet launch, for example: ./arknights-ge-proton.sh --offline

cd "$(dirname "$0")" && exec ./lancet launch --commandline "env WINEPREFIX=\"$HOME/.arknights\" GAMEID=0 PROTONPATH=GE-Proton umu-run %command%" "$@"
