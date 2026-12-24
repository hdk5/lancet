#!/bin/sh
# Starts Arknights through the system's Wine.
# Put it next to lancet and make it executable: chmod +x arknights-wine.sh
# Arguments go to lancet, for example: ./arknights-wine.sh --server jp

cd "$(dirname "$0")" && exec ./lancet --commandline "env WINEPREFIX=\"$HOME/.arknights\" wine %command%" "$@"
