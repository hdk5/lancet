#!/bin/sh
# Starts Arknights through umu-launcher and DWProton.
# Run ./lancet init in the game's folder, then put this next to lancet there and make
# it executable: chmod +x arknights-dwproton.sh
# Arguments go to lancet launch, for example: ./arknights-dwproton.sh --offline

# umu doesn't download DWProton. Left empty, this finds the most recently built
# DWProton in the folders Steam keeps compatibility tools in: its own (native,
# Debian's or Flatpak's), where ProtonPlus and the release archives put it, and
# the system-wide ones distribution packages use. Set it to the full path of
# DWProton's folder to use another one, or one somewhere else.
proton=

if [ -z "$proton" ]; then
    proton=$(
        for dir in \
            "${XDG_DATA_HOME:-$HOME/.local/share}"/Steam/compatibilitytools.d/*/ \
            "$HOME"/.steam/root/compatibilitytools.d/*/ \
            "$HOME"/.var/app/com.valvesoftware.Steam/data/Steam/compatibilitytools.d/*/ \
            /usr/share/steam/compatibilitytools.d/*/ \
            /usr/local/share/steam/compatibilitytools.d/*/
        do
            # A Proton build's version file holds its build time and its name.
            [ -f "$dir/version" ] || continue
            read -r time name < "$dir/version"
            case $name in dwproton*) printf '%s %s\n' "$time" "${dir%/}" ;; esac
        done | sort -n | tail -n 1 | cut -d ' ' -f 2-
    )
    if [ -z "$proton" ]; then
        echo "No DWProton found in Steam's compatibilitytools.d folders: set proton in $0" >&2
        [ -t 0 ] && printf 'Press Enter to close. ' >&2 && read -r _
        exit 1
    fi
fi

cd "$(dirname "$0")" && exec ./lancet launch --commandline "env WINEPREFIX=\"$HOME/.arknights\" GAMEID=0 PROTONPATH=\"$proton\" umu-run %command%" "$@"
