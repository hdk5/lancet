#!/bin/sh
# Starts Arknights through umu-launcher and GE-Proton, which umu downloads and
# keeps up to date by itself.
# Put it next to lancet and make it executable: chmod +x arknights-ge-proton.sh
# Arguments go to lancet, for example: ./arknights-ge-proton.sh --server jp

cd "$(dirname "$0")" && exec ./lancet --commandline "env WINEPREFIX=\"$HOME/.arknights\" GAMEID=0 PROTONPATH=GE-Proton umu-run %command%" "$@"
