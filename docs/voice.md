# Voice

`golem voice` lets you talk to Claude Code on your own GNOME desktop. Hold a key, speak, let go: the answer is read aloud and shown in a small overlay over the other windows. The agent can drive graphical apps through the hidden desktop.

Speech recognition and the voice run on your machine. Only the text of what you said goes to Claude, through your own Claude Code login.

## Turn it on

You need GNOME 48 or later on Wayland, `claude` signed in, and `curl`. Then run `golem voice on`, or open "Golem Voice" from the app grid once `golem voice` has run.

The first start downloads the voice models (620 MB) into `~/.local/share/golem/models`, then GNOME asks you to confirm the shortcut (Super+Alt+Space by default).

The overlay is a GNOME Shell extension that `golem voice on` installs and enables. The Shell only finds new extensions when it starts, so log out and back in once. Until then, answers come as notifications.

It is off until you turn it on. When off, no voice process runs. When on, it keeps the models in memory (about 1.1 GB). The microphone opens only while you talk, and the top bar shows it.

## Commands

| | |
|---|---|
| hold the shortcut | talk; the question leaves when you let go |
| tap the shortcut, or click the overlay | cut the answer and the task in progress |
| `golem voice` | open the settings |
| `golem voice on`, `golem voice off` | turn it on (now and at each login) or off |
| `golem voice status` | print what it is doing |
| `golem voice toggle` | start listening, then send |
| `golem voice stop` | cut the answer and the task in progress |
| `golem voice ask "..."` | ask in writing |
| `golem voice say "..."` | read a text aloud |
| `golem voice new` | start another conversation |

The settings cover the talk mode (hold, or press twice), the interface language, the voice and its speed, the overlay, the model, and what the agent may do. They are stored in `~/.config/golem/voice.toml`. The Flatpak keeps its settings and models in `~/.var/app/io.github.golem_desktop.golem`.

## What the agent may do

- Talk only: no tools.
- Golem (default): read files, search the web, and run single `golem` commands on the hidden desktop. A hook refuses any other shell command, whatever your own Claude Code rules allow. This is not a sandbox: `golem run` starts any program with your rights.
- Everything: `bypassPermissions`, no question asked.

The agent is told to ask you before it sends, deletes, buys or signs in. That is an instruction to the model, not a lock.

## Translate

Add `locales/<code>.yml` with the same keys as `en.yml`. A test checks that none is missing.

## How it works

The code is in `src/voice/`:

- `shortcut.rs`: the GlobalShortcuts portal reports the key going down and up.
- `audio.rs`: PipeWire, for the microphone and the speakers. `GOLEM_VOICE_MIC` and `GOLEM_VOICE_SPEAKERS` pick a node by name.
- `speech.rs`: Parakeet v3 for recognition and Supertonic 3 for the voice, through sherpa-onnx, on the CPU.
- `agent.rs`: one `claude -p` process with streamed JSON both ways; `guard.rs` is its hook.
- `overlay.rs`: a D-Bus service that `extension/`, the GNOME Shell extension, draws from. GNOME lets no Wayland window place itself above the others, so the Shell has to draw it.
- `settings.rs`: the GPUI settings window.
