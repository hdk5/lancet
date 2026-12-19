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

Keep one launcher file per server next to `lancet.exe`, and double-click the one you want. On Windows, a `.bat` file such as `Arknights JP.bat`:

```bat
@cd /d "%~dp0"
@lancet.exe --server jp || pause
```

The `|| pause` keeps the window open after an error: run from a `.bat`, lancet can't tell that the window will close.

On Linux, a shell script:

```sh
#!/bin/sh
cd "$(dirname "$0")" && exec ./lancet --server jp "$@"
```

A shortcut works too: add `--server jp` to its target, and set "Start in" to the folder with the games.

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
| `lancet verify` | Check every file's checksum and download damaged ones again |
| `lancet status` | Show the server, folder, installed and latest version |

Options for every command:

| Option | Meaning |
|---|---|
| `--server <en\|jp\|kr>` | The server, instead of working it out |
| `--path <folder>` | The install folder, instead of looking for one |
| `--commandline <command>` | How to start the game, like Steam's launch options (below) |
| `-v`, `--verbose` | Show URLs, each file's progress and retries |

### `--commandline`

`%command%` stands for the game and its arguments, so a wrapper goes before it:

```
lancet --commandline "umu-run %command%"
```

Without `%command%`, the words go after the game's own arguments:

```
lancet --commandline "-popupwindow"
```

Words are split at spaces, and quotes keep spaces inside one. There's no shell: `$VAR` isn't expanded and `VAR=value` doesn't set anything, so use `env` to set variables. Backslashes are plain characters, so Windows paths need no escaping.

## Linux

The game is a Windows program, so it needs Wine or Proton. lancet doesn't pick one for you: you pass it with `--commandline`. Without it, lancet runs the `.exe` directly, which works only if your system is set up to open `.exe` files with Wine.

We recommend [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) with [GE-Proton](https://github.com/GloriousEggroll/proton-ge-custom). umu runs Proton the way Steam does, without needing Steam, and `PROTONPATH=GE-Proton` makes it download the latest GE-Proton by itself:

```sh
./lancet --commandline "env WINEPREFIX=$HOME/.arknights GAMEID=0 PROTONPATH=GE-Proton umu-run %command%"
```

Any other way works too:

```sh
./lancet --commandline "wine %command%"
./lancet --commandline "env WINEPREFIX=$HOME/.arknights wine %command%"
```

lancet doesn't remember the command, so put it in a script like the one in [Several servers](#several-servers).

lancet won't update while the game is running, and it can see the game running under Wine or Proton too.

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

With a recent stable Rust:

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
