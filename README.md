# golem

A hidden GNOME desktop that an agent drives from the command line.

golem starts a headless GNOME Shell with a virtual screen on its own D-Bus bus, then takes clicks, keystrokes and screenshots from the shell. Apps launched in it run as they would on a real desktop, but nothing shows on your screen and your mouse and keyboard stay yours. It keeps working while your session is locked.

It was written for coding agents (Claude Code, Codex...) that need a GUI now and then: fill in a form in a web app, test an interface, read what a desktop app shows. The agent reads the screen either as a screenshot or as the accessibility tree of the app, as text.

```console
$ golem run firefox --no-remote --profile ~/.cache/golem-firefox https://en.wikipedia.org
hidden desktop started
started pid 1664349
$ golem act --no-shot 'wait-for "Welcome to Wikipedia"'
wait-for "Welcome to Wikipedia" -> #59 heading "Welcome to Wikipedia" (641 ms)
1 done in 641 ms
$ golem elements | grep -i search
#63 entry "Search Wikipedia" editable
#65 button "Search"
$ golem act 'type #63 "Wayland compositor"' 'press enter' 'wait-for "Wayland (protocol)"'
wait-for "Wayland (protocol)" -> #83 heading "Wayland (protocol)" (867 ms)
3 done in 869 ms; screen changed (settled after 16 ms)
/run/user/1000/golem/shots/00001.png
```

## Requirements

- GNOME Shell with `--headless` and `--virtual-monitor` (tested with GNOME Shell 50 on Ubuntu 26.04)
- PipeWire, and the AT-SPI bus (`at-spi2-core`) for `golem elements`
- systemd user services, so the desktop outlives the shell that started it

No udev rule, no uinput, no root: input goes through Mutter's remote desktop API on the private bus, and the screen comes from Mutter's screen cast over PipeWire.

## Install

The [releases](https://github.com/golem-desktop/golem/releases) have a `.deb`, an `.rpm`, a `.flatpak` and a plain binary, for x86-64 and ARM64.

```sh
sudo apt install ./golem_*.deb       # Ubuntu 25.04, Debian 13 or later
sudo dnf install ./golem-*.rpm       # Fedora 42 or later
flatpak install ./golem_*.flatpak    # then: flatpak run io.github.golem_desktop.golem
```

GNOME Shell and the apps golem drives run outside the Flatpak, so it may start any program on your machine: it is a way to install golem, not a sandbox. For a `golem` command that agents find too:

```sh
printf '#!/bin/sh\nexec flatpak run io.github.golem_desktop.golem "$@"\n' > ~/.local/bin/golem
chmod +x ~/.local/bin/golem
```

To build it:

```sh
sudo apt install libpipewire-0.3-dev libclang-dev libxkbcommon-x11-dev
cargo install --locked --git https://github.com/golem-desktop/golem
```

## Usage

| Command | What it does |
|---|---|
| `golem up` | start the hidden desktop (any other command starts it too) |
| `golem run PROG [ARGS...]` | launch an app inside it |
| `golem act CMD...` | run commands, wait for the screen to settle, print a screenshot path |
| `golem shot [X Y W H]` | save a screenshot, or a crop of it |
| `golem elements [APP]` | list the buttons, fields, links and text of the active app as `#N` |
| `golem env` | print the environment that puts any program in the hidden desktop |
| `golem down` | ask every app to quit, then stop the desktop |
| `golem --live ...` | the same commands on your own desktop, see below |
| `golem voice` | talk to Claude Code, see below |

`golem act` takes commands such as `click 400 300`, `type "hello\n"`, `press ctrl+l`, `press #12`, `type #23 "text"` and `wait-for "Saved"`. See [commands](docs/commands.md) for all of them and [how it works](docs/architecture.md) for the design.

## On your own desktop

`golem --live` drives the desktop you are looking at instead of the hidden one:

```console
$ golem --live windows
1 Slack "general" (screen 2, workspace 1, active)
2 Files "Home" (screen 1, workspace 1, minimized)
$ golem --live act 'window "Files"' 'press ctrl+l'
```

The first time, GNOME asks for your permission: pick the screens, turn on remote interaction and leave "Remember this choice" checked. Later calls ask nothing. An orange icon in the top bar shows that golem is connected; clicking it disconnects golem and takes the permission back. golem also disconnects by itself after five minutes without a command.

The agent then sees everything on the shared screens, and shares your mouse and keyboard with you. See [how it works](docs/architecture.md#your-own-desktop).

## With an agent

[skill/SKILL.md](skill/SKILL.md) is an [Agent Skill](https://docs.claude.com/en/docs/agents-and-tools/agent-skills/overview) that teaches an agent the loop: list elements first, act on them, wait on text instead of fixed delays, fall back to screenshots for canvas content. Copy it into `~/.claude/skills/golem/` for Claude Code.

## By voice

`golem voice on` lets you talk to Claude Code from your own desktop: hold a key, speak, and the answer is read aloud and shown in an overlay. Recognition and voice run locally. It is off by default and has a settings window in English, French, German and Spanish. See [voice](docs/voice.md).

## License

[GPL-3.0-or-later](LICENSE)
