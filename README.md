# lancet

A small command-line launcher and updater for the Arknights PC client, for the EN, JP and KR servers. It installs the game, keeps it up to date, and starts it. That's all it does: no news, no banners, no background service.

lancet is an unofficial tool, not made or endorsed by Yostar or Hypergryph.

## Getting it

Download from the [Releases page](https://github.com/hdk5/lancet/releases/latest):

- **Windows:** `lancet-windows-x86_64.exe`. It's a single file with nothing to install. It isn't signed at the moment, so Windows may say "Windows protected your PC" the first time you run it: choose "More info", then "Run anyway".
- **Linux:** `lancet-linux-x86_64`. It's a single static executable that runs on any distribution. Set its executable flag after downloading:
  ```sh
  chmod +x lancet-linux-x86_64
  ```

`SHA256SUMS` lists the checksums of both downloads.

Development builds, made from every commit to `master`, are on the [CI page](https://github.com/hdk5/lancet/actions/workflows/ci.yml?query=branch%3Amaster): open a run and download its files under "Artifacts". They carry the same names as the release files, but have no checksums, need a GitHub login, and expire after 90 days.

The examples below call it `lancet.exe` on Windows and `lancet` on Linux: rename the download to match, or use its full name in them.

## Quick start

**On Windows,** put `lancet.exe` in the folder where you want the game, for example `D:\Games`, and double-click it.

**On Linux,** the game needs Wine or Proton, so you start lancet through a small script that sets it up. The easy way:

1. Install [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher).
2. Put the download, renamed to `lancet`, and [arknights-ge-proton.sh](examples/linux/arknights-ge-proton.sh) in the folder where you want the game, and make both executable with `chmod +x`.
3. Run `./arknights-ge-proton.sh` in a terminal.

Plain `./lancet` installs the game too, but usually can't start it. [Linux](#linux) has more about this and the other ways to run the game.

What happens then:

- **The first time,** it installs the game into a new folder next to it, `D:\Games\Arknights_EN` (or `_JP`, `_KR`), and starts it. It shows what it's about to download, then goes ahead without asking.
- **After that,** it updates the game if a new version is out, then starts it.

The console window closes when the game starts. If something goes wrong, it stays open to show the error.

On Windows, expect a prompt for administrator rights each time the game starts. The game itself asks for them, and doesn't start if you decline. lancet runs without them.

Run from a terminal instead, lancet stays until the game exits, like any program started there: the game's output (or Wine's) shows in the terminal, and if the game exits with an error, lancet says so.

Stopped halfway, by closing the window, pressing Ctrl+C or losing the connection? Run it again: it picks up where it left off.

lancet downloads the game client itself, about 3.6 GB for EN. On first start the game downloads most of its data on its own, about 22 GB for EN, as it does with the official launcher. Leave room for both, about 26 GB: lancet checks the free space only for its own download.

## Which server and which folder

lancet keeps no settings. It works out both every time:

- **Folder:** it looks for an install in the current folder and in `Arknights_EN`, `Arknights_JP` and `Arknights_KR` inside it. When there's none, it installs into `Arknights_<server>` there. Double-clicking runs it in its own folder; in a terminal, it's the folder you're in.
- **Server:** the server of the install it finds. With no install yet, your system language decides: Japanese → JP, Korean → KR, anything else → EN.

It always prints what it chose and why, e.g. `Server: JP (from locale ja-JP)`. To choose yourself:

```
lancet --server kr
lancet --path "D:\Games\Arknights KR"
```

`--path` is the install folder itself, not the folder that contains it.

### Several servers

Keep the installs side by side, with one `lancet.exe` next to them, and make a [launcher](#launchers) for each server that passes its `--server`.

### Using an official launcher's install

lancet keeps its state in the same files as the official launcher, so it can take over an existing install:

```
lancet --path "C:\YostarGames\Arknights_EN"
```

Don't run lancet and the official launcher on the same folder at the same time.

## Commands

| Command | What it does |
|---|---|
| `lancet` | Install if needed, otherwise update if needed, then start the game |
| `lancet install` | Install, or finish an interrupted install, without starting the game |
| `lancet update` | Update if needed, without starting the game |
| `lancet launch` | Update if needed, then start the game; never installs |
| `lancet launch --offline` | Start the game without going online: only checks that every file has the right size |
| `lancet verify` | Check every file's checksum and download damaged ones again. An outdated install is updated on the way |
| `lancet status` | Show the server, folder, installed and latest version |

Options for every command:

| Option | Meaning |
|---|---|
| `--server <en\|jp\|kr>` | The server, instead of working it out |
| `--path <folder>` | The install folder, instead of looking for one |
| `--commandline <command>` | How to start the game, like Steam's launch options (below) |
| `-v`, `--verbose` | Show URLs, each file's progress and retries |

### `--commandline`

It works like Steam's launch options. `%command%` stands for the game and its arguments, so a wrapper goes before it:

```
lancet --commandline "umu-run %command%"
```

Without `%command%`, the words go after the game's own arguments:

```
lancet --commandline "-popupwindow"
```

As in Steam, `%command%` is replaced as text, wherever it is. It becomes the game's path and arguments, each in double quotes. So it also works inside a word or a quoted argument, for wrappers that take a whole command as one argument:

```
lancet --commandline "sh -c 'gamemoderun %command%'"
```

Because the quotes are added for you, don't put `%command%` in double quotes yourself: the quotes would double up and a path with spaces would split.

Then the line is split into words at spaces, and quotes keep spaces inside one. Backslashes are plain characters, so Windows paths need no escaping.

There's no shell, on Linux either, where Steam does use one. So launch options written for Steam on Linux may need a change:

- **Variables:** `VAR=value` in front doesn't set anything, so put `env` before it: `env VAR=value wrapper %command%`.
- **`%command%` inside double quotes**, as in `bash -c "wrapper %command%"`: use single quotes instead, `bash -c 'wrapper %command%'`. Steam on Linux puts the game's path in single quotes, lancet in double ones.
- **Anything else a shell does**, such as `$VAR`, `;`, `&&` or a `#` comment: start a shell yourself, with the line in single quotes: `sh -c 'first-command; wrapper %command%'`.

The wrapper runs in the game's folder. Give its full path, or just its name if it's in `PATH`: a relative path starts from the folder lancet was started in on Windows, but from the game's folder on Linux.

In a `.bat` file, double the percent signs, as in `--commandline "wrapper %%command%%"`. Windows takes `%command%` there for a variable of its own and removes it, so lancet would start the game without the wrapper.

## Linux

The game is a Windows program, so it needs Wine or Proton. lancet doesn't pick one for you: you pass it with `--commandline`. Without it, lancet runs the `.exe` directly, which works only if your system is set up to open `.exe` files with Wine.

[examples/linux](examples/linux) has a script for each of these ways to run it. Put the script next to `lancet`, make it executable with `chmod +x`, and run it instead of lancet: it passes its arguments on, as in `./arknights-ge-proton.sh --server jp`.

- **[umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) with [GE-Proton](https://github.com/GloriousEggroll/proton-ge-custom)**, the easy way: [arknights-ge-proton.sh](examples/linux/arknights-ge-proton.sh). umu runs Proton the way Steam does, without needing Steam, and downloads the latest GE-Proton by itself.
- **umu-launcher with [DWProton](https://dawn.wine/dawn-winery/dwproton)**, if you already have it for other gacha games: [arknights-dwproton.sh](examples/linux/arknights-dwproton.sh). umu doesn't download DWProton: the script uses the most recently built one in the folders Steam keeps compatibility tools in, native, Flatpak or system-wide, or the one you set as `proton` in it. It has no fixes of its own for Arknights yet, so it's there to save you a second Proton, not because it runs the game better.
- **Wine** from your distribution: [arknights-wine.sh](examples/linux/arknights-wine.sh).

Any other Wine or Proton setup works too: each script is only lancet with a `--commandline`.

With umu, run the script from a terminal the first time. Before the game starts, umu downloads the Steam Runtime (and GE-Proton), which takes a few minutes, and in a terminal you see the downloads and Wine's output. Started from a [launcher](#launchers), lancet's window closes a few seconds after umu starts, and nothing shows until the game appears.

lancet won't start a game that's already running, or change its files, and it can see the game running under Wine or Proton too.

## Launchers

lancet keeps no settings, so options you always use, such as `--server jp` or the `--commandline` Linux needs, go into a launcher you double-click instead of lancet itself.

A launcher should give lancet a window of its own, as double-clicking it does: the window then closes when the game starts and stays open after an error. If it shares a window with something else, such as a shell or a `.bat` file, lancet can't tell it from a terminal and keeps it open until the game exits.

### Windows

**A shortcut:** right-click `lancet.exe`, choose "Create shortcut" (under "Show more options" on Windows 11), and name it, for example, `Arknights JP`. In its Properties, add ` --server jp` to the end of "Target". Leave "Start in" as it is: the folder with `lancet.exe`. Once the game is installed, give the shortcut the game's icon: "Change Icon…", then "Browse…" to `Arknights.exe` in the game's folder, such as `Arknights_JP\Arknights.exe`.

Or put [make-shortcut.bat](examples/windows/make-shortcut.bat) next to `lancet.exe` and double-click it: it makes the same shortcut, `Arknights JP`, with `--server jp`, and with the game's icon if the game is installed. Run it again after the install to get the icon. Change the name, options and icon at its top for another server.

**A `.bat` file** next to `lancet.exe`: [arknights-jp.bat](examples/windows/arknights-jp.bat). `start` opens a new window for lancet and lets the `.bat` file's window close. Without it, lancet would share that window and keep it open until the game exits.

### Linux

**A shell script:** one of the scripts from [Linux](#linux). Each ends with `exec`, which makes lancet take the script's place, so in a terminal window opened just for the script, it closes that window when the game starts. Run from a shell you keep using, it stays until the game exits, as lancet itself does. For one script per server, copy it and add `--server` to the `lancet` line of each copy.

**A desktop entry** puts it in the application menu of GNOME, KDE Plasma, Xfce, Cinnamon and other desktops: [arknights-jp.desktop](examples/linux/arknights-jp.desktop), which starts one of those scripts with `--server jp`. `Terminal=true` opens a terminal window for lancet's progress that closes when the game starts. With umu, run the script once from a terminal first.

## When it stops with an error

| Exit code | Meaning |
|---|---|
| 0 | Done |
| 1 | Something failed: network, disk, the game is running, the game didn't start, ... |
| 2 | Wrong command-line options, including a `--server` or `--path` that doesn't match the folder |

Common cases:

- **The game is running; close it first.** `install`, `update` and `verify` can replace the game's files, so they don't run while it does. lancet never closes the game for you.
- **Another lancet is already working on this folder.** Wait for it to finish.
- **Not enough free space.** lancet checks before it downloads anything, but only for its own download, not for what the game downloads later.
- **The folder holds another server's install.** lancet never switches servers or folders by itself: pass the right `--server` or `--path`.

Network errors are retried. If one still fails, run lancet again: finished files aren't downloaded twice.

## What it doesn't do

- Update itself
- Uninstall the game
- Close a running game
- Show news, banners or notices
- Use proxy settings other than the standard `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY` variables

## Building

With Rust 1.100 or later:

```
cargo build --release
```

This gives `target/release/lancet` (`lancet.exe` on Windows). It compiles the aws-lc crypto library, which needs a C compiler: the one Rust already uses on Windows, `gcc` or `clang` on Linux. For the static Linux build that the releases use:

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
```

This needs musl's compiler wrapper, `musl-gcc` (`musl-tools` on Debian and Ubuntu, `musl` on Arch).

## License

[MIT](LICENSE)
