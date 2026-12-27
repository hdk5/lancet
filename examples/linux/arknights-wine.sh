#!/bin/sh
# Starts Arknights through the system's Wine.
# Run ./lancet init in the game's folder, then put this next to lancet there and make
# it executable: chmod +x arknights-wine.sh
# Arguments go to lancet launch, for example: ./arknights-wine.sh --offline

cd "$(dirname "$0")" && exec ./lancet launch --commandline "env WINEPREFIX=\"$HOME/.arknights\" wine %command%" "$@"
