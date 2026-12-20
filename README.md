# lancet

A small command-line launcher and updater for the Arknights PC client, for the EN, JP and KR servers. It installs the game, keeps it up to date, and starts it. That's all it does: no news, no banners, no background service.

lancet is an unofficial tool, not made or endorsed by Yostar or Hypergryph.

## Getting it

Download from the [Releases page](https://github.com/hdk5/lancet/releases/latest):

- **Windows:** `lancet-windows-x86_64.exe`. It's a single file with nothing to install.
- **Linux:** `lancet-linux-x86_64`. It's a single static executable that runs on any distribution. Set its executable flag after downloading:
  ```sh
  chmod +x lancet-linux-x86_64
  ```

`SHA256SUMS` lists the checksums of both downloads.

Development builds, made from every commit to `master`, are on the [CI page](https://github.com/hdk5/lancet/actions/workflows/ci.yml?query=branch%3Amaster): open a run and download its files under "Artifacts". They carry the same names as the release files, but have no checksums, need a GitHub login, and expire after 90 days.

The examples below call it `lancet.exe` on Windows and `lancet` on Linux: rename the download to match, or use its full name in them.

## Quick start

Put `lancet.exe` in the folder where you want the game, for example `D:\Games`, and double-click it.

- **The first time,** it installs the game into a new folder next to it, `D:\Games\Arknights_EN` (or `_JP`, `_KR`), and starts it. It shows what it's about to download, then goes ahead without asking.
- **After that,** it updates the game if a new version is out, then starts it.

The console window closes when the game starts. If something goes wrong, it stays open to show the error.

Run from a terminal instead, lancet stays until the game exits, like any program started there: the game's output (or Wine's) shows in the terminal, and if the game exits with an error, lancet says so.

Stopped halfway, by closing the window, pressing Ctrl+C or losing the connection? Run it again: it picks up where it left off.

lancet downloads the game client itself, about 3.6 GB for EN. On first start the game downloads most of its data on its own, about 22 GB for EN, as it does with the official launcher.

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

As in Steam, `%command%` is replaced as text, wherever it is, with the game's path and arguments, each in double quotes. So it also works inside a word or a quoted argument, for wrappers that take a whole command as one argument:

```
lancet --commandline "sh -c 'gamemoderun %command%'"
```

Because the quotes are added for you, don't put `%command%` in double quotes yourself: as in Steam, the quotes would double up and a path with spaces would split.

Then the line is split into words at spaces, and quotes keep spaces inside one. There's no shell: `$VAR` isn't expanded and `VAR=value` doesn't set anything, so use `env` to set variables. Backslashes are plain characters, so Windows paths need no escaping.

## Linux

The game is a Windows program, so it needs Wine or Proton. lancet doesn't pick one for you: you pass it with `--commandline`. Without it, lancet runs the `.exe` directly, which works only if your system is set up to open `.exe` files with Wine.

We recommend [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) with [GE-Proton](https://github.com/GloriousEggroll/proton-ge-custom). umu runs Proton the way Steam does, without needing Steam, and `PROTONPATH=GE-Proton` makes it download the latest GE-Proton by itself:

```sh
./lancet --commandline "env WINEPREFIX=$HOME/.arknights GAMEID=0 PROTONPATH=GE-Proton umu-run %command%"
```

The first time, run it from a terminal, as above. Before the game starts, umu downloads GE-Proton and the Steam Runtime, which takes a few minutes, and in a terminal you see the downloads and Wine's output. Started from a [launcher](#launchers), lancet's window closes a few seconds after umu starts, and nothing shows until the game appears.

Any other way works too:

```sh
./lancet --commandline "wine %command%"
./lancet --commandline "env WINEPREFIX=$HOME/.arknights wine %command%"
```

lancet doesn't remember the command, so put it in a [launcher](#launchers).

lancet won't update while the game is running, and it can see the game running under Wine or Proton too.

## Launchers

lancet keeps no settings, so options you always use, such as `--server jp` or the `--commandline` Linux needs, go into a launcher you double-click instead of lancet itself.

A launcher should give lancet a window of its own, as double-clicking it does: the window then closes when the game starts and stays open after an error. If it shares a window with something else, such as a shell or a `.bat` file, lancet can't tell it from a terminal and keeps it open until the game exits.

### Windows

**A shortcut:** right-click `lancet.exe`, choose "Create shortcut" (under "Show more options" on Windows 11), and name it, for example, `Arknights JP`. In its Properties, add ` --server jp` to the end of "Target". Leave "Start in" as it is: the folder with `lancet.exe`.

**A `.bat` file** next to `lancet.exe`, such as `Arknights JP.bat`:

```bat
@start "" /d "%~dp0" "%~dp0lancet.exe" --server jp
```

`start` opens a new window for lancet and lets the `.bat` file's window close. Without it, lancet would share that window and keep it open until the game exits.

### Linux

**A desktop entry** puts it in the application menu of GNOME, KDE Plasma, Xfce, Cinnamon and other desktops. Save it as `~/.local/share/applications/arknights-jp.desktop`:

```ini
[Desktop Entry]
Type=Application
Name=Arknights JP
Exec=/home/you/Games/lancet --server jp
Path=/home/you/Games
Terminal=true
Categories=Game;
```

`Path` is the folder lancet runs in, and `Terminal=true` opens a terminal window for lancet's progress that closes when the game starts. There's no shell, so paths must be absolute (`~` and `$HOME` don't work), and a `%` is written `%%`. With the command from [Linux](#linux), best used once from a terminal first:

```ini
Exec=/home/you/Games/lancet --server jp --commandline "env WINEPREFIX=/home/you/.arknights GAMEID=0 PROTONPATH=GE-Proton umu-run %%command%%"
```

**A shell script** next to `lancet`, such as `arknights-jp.sh`, made executable with `chmod +x`:

```sh
#!/bin/sh
cd "$(dirname "$0")" && exec ./lancet --server jp "$@"
```

`exec` makes lancet take the script's place, so in a terminal window opened just for the script, it closes that window when the game starts. Run from a shell you keep using, it stays until the game exits, as lancet itself does.

## When it stops with an error

| Exit code | Meaning |
|---|---|
| 0 | Done |
| 1 | Something failed: network, disk, the game is running, the game didn't start, ... |
| 2 | Wrong command-line options, including a `--server` or `--path` that doesn't match the folder |

Common cases:

- **The game is running; close it to update.** lancet never closes the game for you.
- **Another lancet is already working on this folder.** Wait for it to finish.
- **Not enough free space.** lancet checks before it downloads anything.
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
