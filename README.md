# lancet

A small command-line launcher and updater for the Arknights PC client, for the EN, JP and KR servers. It installs the game, keeps it up to date, and starts it. That's all it does: no news, no banners, no background service.

lancet is an unofficial tool, not made or endorsed by Yostar or Hypergryph.

> [!WARNING]
> lancet is in active development. Anything about its interface, such as its commands, options and output, may change at any time.
>
> AI is heavily involved in its development, under human supervision.

## Getting it

Download from the [Releases page](https://github.com/hdk5/lancet/releases/latest):

- **Windows:** `lancet-windows-x86_64.exe`. It's a single file with nothing to install. It isn't signed at the moment, so Windows may say "Windows protected your PC" the first time you run it: choose "More info", then "Run anyway".
- **Linux:** `lancet-linux-x86_64`. It's a single static executable that runs on any distribution. Set its executable flag after downloading:
  ```sh
  chmod +x lancet-linux-x86_64
  ```

`SHA256SUMS` lists the checksums of both downloads.

Development builds, made from every commit to `master`, are on the [CI page](https://github.com/hdk5/lancet/actions/workflows/ci.yml?query=branch%3Amaster): open a run and download its files under "Artifacts". They carry the same names as the release files, but have no checksums, need a GitHub login, and expire after 90 days.

The examples below call it `lancet`: rename the download to `lancet.exe` on Windows and `lancet` on Linux to match. Type `.\lancet.exe` or `./lancet` to run it from the folder you're in, or put it in a folder in your `PATH`, such as `~/.local/bin`.

## Quick start

lancet runs in a terminal and works on the folder you're in, like git or cargo.

**On Windows:**

1. Make a folder for the game, for example `D:\Games\Arknights`, and put `lancet.exe` in it.
2. Open a terminal there: right-click in the folder and choose "Open in Terminal".
3. Start a new install there, then download and start the game:
   ```
   .\lancet.exe init
   .\lancet.exe launch
   ```

**On Linux,** the game needs Wine or Proton, so you start it through a small script that sets it up. The easy way:

1. Install [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher).
2. Make a folder for the game, put the download in it, renamed to `lancet`, and make it executable with `chmod +x lancet`.
3. In a terminal in that folder, run `./lancet init`.
4. Put [arknights-ge-proton.sh](examples/linux/arknights-ge-proton.sh) in the same folder, make it executable too, and run `./arknights-ge-proton.sh`. It downloads the game, then starts it. Add it only after `init`, which needs a folder without other files.

`./lancet launch` without a script doesn't start the game there. [Linux](#linux) has more about this and the other ways to run it.

`init` picks the server by your system language; add `--server en`, `jp` or `kr` to choose it yourself. It downloads nothing yet: the first `launch` does, after showing how much, without asking. To download the game without starting it, use `lancet update`.

From then on you only need `launch`: it updates the game if a new version is out, then starts it. A [launcher](#launchers) does that with a double-click.

On Windows, expect a prompt for administrator rights each time the game starts. The game itself asks for them, and doesn't start if you decline. lancet runs without them.

In a terminal, lancet stays until the game exits, like any program started there: the game's output (or Wine's) shows in the terminal, and if the game exits with an error, lancet says so.

Stopped halfway, by closing the window, pressing Ctrl+C or losing the connection? Run the same command again: it picks up where it left off.

lancet downloads the game client itself, about 3.6 GB for EN. On first start the game downloads most of its data on its own, about 22 GB for EN, as it does with the official launcher. Leave room for both, about 26 GB: lancet checks the free space only for its own download.

## Which folder and which server

lancet keeps no settings. It works out both every time:

- **Folder:** the one you're in, or the one you give with `--path`. lancet doesn't look for installs anywhere else, subfolders included. A new install needs a folder that's empty apart from lancet itself, or one that doesn't exist yet.
- **Server:** an install knows its own server, so you choose one only for a new install, with `--server`. Without it, your system language decides: Japanese → JP, Korean → KR, anything else → EN.

```
lancet init --server kr
lancet init --server jp --path "D:\Games\Arknights JP"
```

`init` prints the server it chose and why, e.g. `Server JP (from locale ja-JP)`. If that's the wrong server, empty the folder and run `init` again with `--server`: after `init`, the folder belongs to its server.

### Several servers

Give each server a folder of its own. One lancet is enough for all of them: go to the folder, or use `--path`.

### Using an official launcher's install

lancet keeps its state in the same files as the official launcher, so it can take over an existing install:

```
lancet launch --path "C:\YostarGames\Arknights_EN"
```

Don't run lancet and the official launcher on the same folder at the same time.

## Commands

| Command | What it does |
|---|---|
| `lancet init` | Start a new install in the folder: choose its server, download nothing yet |
| `lancet update` | Download the game, or update it if needed, without starting it |
| `lancet launch` | Do what `update` does, then start the game |
| `lancet launch --offline` | Start the game without going online: only checks that every file has the right size |
| `lancet verify` | Check every file's checksum and download damaged ones again. An outdated install is updated on the way |
| `lancet status` | Show the server, folder, installed and latest version |

Without a command, lancet only shows its help. `init` leaves an install that's already there as it is; all other commands need one. They also finish a download that was interrupted, except `launch --offline` and `status`.

Options for every command:

| Option | Meaning |
|---|---|
| `--path <folder>` | The install folder, instead of the one you're in |
| `-v`, `--verbose` | Show URLs, each file's progress and retries |

Options for one command:

| Option | Meaning |
|---|---|
| `init --server <en\|jp\|kr>` | The server of a new install, instead of going by the system language |
| `launch --offline` | Don't go online (above) |
| `launch --commandline <command>` | How to start the game, like Steam's launch options (below) |

### `--commandline`

It works like Steam's launch options. `%command%` stands for the game and its arguments, so a wrapper goes before it:

```
lancet launch --commandline "umu-run %command%"
```

Without `%command%`, the words go after the game's own arguments:

```
lancet launch --commandline "-popupwindow"
```

That's for Windows. [On Linux](#linux), `%command%` is required.

As in Steam, `%command%` is replaced as text, wherever it is. It becomes the game's path and arguments, each in double quotes. So it also works inside a word or a quoted argument, for wrappers that take a whole command as one argument:

```
lancet launch --commandline "sh -c 'gamemoderun %command%'"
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

The game is a Windows program, so it needs Wine or Proton. lancet doesn't pick one for you: you pass it with `--commandline`. That's required on Linux, with `%command%` in it: without it, `lancet launch` stops before downloading anything.

[examples/linux](examples/linux) has a script for each of these ways to run it. After `lancet init`, put the script next to `lancet` in the game's folder, make it executable with `chmod +x`, and run it instead of `lancet launch`: it passes its arguments on, as in `./arknights-ge-proton.sh --offline`.

- **[umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) with [GE-Proton](https://github.com/GloriousEggroll/proton-ge-custom)**, the easy way: [arknights-ge-proton.sh](examples/linux/arknights-ge-proton.sh). umu runs Proton the way Steam does, without needing Steam, and downloads the latest GE-Proton by itself.
- **umu-launcher with [DWProton](https://dawn.wine/dawn-winery/dwproton)**, if you already have it for other gacha games: [arknights-dwproton.sh](examples/linux/arknights-dwproton.sh). umu doesn't download DWProton: the script uses the most recently built one in the folders Steam keeps compatibility tools in, native, Flatpak or system-wide, or the one you set as `proton` in it. It has no fixes of its own for Arknights yet, so it's there to save you a second Proton, not because it runs the game better.
- **Wine** from your distribution: [arknights-wine.sh](examples/linux/arknights-wine.sh).

Any other Wine or Proton setup works too: each script is only `lancet launch` with a `--commandline`.

With umu, run the script from a terminal the first time. Before the game starts, umu downloads the Steam Runtime (and GE-Proton), which takes a few minutes, and in a terminal you see the downloads and Wine's output. Started from a [launcher](#launchers), lancet's window closes a few seconds after umu starts, and nothing shows until the game appears.

lancet won't start a game that's already running, or change its files, and it can see the game running under Wine or Proton too.

## Launchers

Double-clicking lancet itself only shows its help. To start the game with a double-click, make a launcher that runs `lancet launch`, with the options you always use, such as the `--commandline` Linux needs.

A launcher should give lancet a window of its own: the window then closes when the game starts and stays open after an error. If it shares a window with something else, such as a shell or a `.bat` file, lancet can't tell it from a terminal and keeps it open until the game exits.

### Windows

**A shortcut:** right-click `lancet.exe`, choose "Create shortcut" (under "Show more options" on Windows 11), and name it, for example, `Arknights`. In its Properties, add ` launch` to the end of "Target". Leave "Start in" as it is if `lancet.exe` is in the game's folder; otherwise, set it to that folder. For the game's icon, choose "Change Icon…", then "Browse…" to `Arknights.exe` in the game's folder.

Or, once the game is downloaded, put [make-shortcut.bat](examples/windows/make-shortcut.bat) next to `lancet.exe` in the game's folder and double-click it: it makes the same shortcut, with the game's icon. The name, options and icon are at its top.

**A `.bat` file** next to `lancet.exe` in the game's folder: [arknights.bat](examples/windows/arknights.bat). `start` opens a new window for lancet and lets the `.bat` file's window close. Without it, lancet would share that window and keep it open until the game exits.

### Linux

**A shell script:** one of the scripts from [Linux](#linux). Each ends with `exec`, which makes lancet take the script's place, so in a terminal window opened just for the script, it closes that window when the game starts. Run from a shell you keep using, it stays until the game exits, as lancet itself does. For several servers with one lancet, copy the script and add the game's `--path` to the `lancet` line of each copy.

**A desktop entry** puts it in the application menu of GNOME, KDE Plasma, Xfce, Cinnamon and other desktops: [arknights.desktop](examples/linux/arknights.desktop), which starts one of those scripts. `Terminal=true` opens a terminal window for lancet's progress that closes when the game starts. With umu, run the script once from a terminal first.

## When it stops with an error

| Exit code | Meaning |
|---|---|
| 0 | Done |
| 1 | Something failed: network, disk, the game is running, the game didn't start, ... |
| 2 | Wrong command-line options, including no command, or a `--server` other than that of the install in the folder |

Common cases:

- **The game is running; close it first.** `update` and `verify` can replace the game's files, so they don't run while it does. lancet never closes the game for you.
- **Another lancet is already working on this folder.** Wait for it to finish.
- **Not enough free space.** lancet checks before it downloads anything, but only for its own download, not for what the game downloads later.
- **There's no install in the folder.** lancet looks only in the folder you're in: go to the game's folder, or give it with `--path`. For a new install, run `lancet init` first.
- **The folder holds other files, or another server's install.** A new install needs a folder of its own: choose another one with `--path`.

Network errors are retried. If one still fails, run the same command again: finished files aren't downloaded twice.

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
