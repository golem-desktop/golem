# How it works

## The desktop

`golem` starts a daemon as the transient user service `golem.service`, so that it outlives the terminal or agent session that started it. The daemon:

1. starts a `dbus-daemon` with its own configuration, whose service directory only links the services a desktop needs (dconf, the accessibility bus, IBus, the portals). Services such as online accounts, Evolution or the file manager would otherwise start in the hidden session and act on the user's real accounts;
2. starts `gnome-shell --headless --wayland --no-x11 --virtual-monitor WxH` on that bus, with its own Wayland socket `golem-<pid>`;
3. opens a remote desktop session and a screen cast of the virtual monitor through Mutter's own D-Bus API (`org.gnome.Mutter.RemoteDesktop` and `org.gnome.Mutter.ScreenCast`). The portals would ask the user for permission; on a private bus that only golem uses, Mutter's API needs none;
4. listens on `$XDG_RUNTIME_DIR/golem/sock` for JSON requests from the `golem` command.

Apps get the hidden desktop through their environment: `WAYLAND_DISPLAY`, `DBUS_SESSION_BUS_ADDRESS`, and the variables that switch GTK, Qt, Firefox and Electron to Wayland and turn accessibility on. `golem env` prints them.

In a Flatpak, `src/host.rs` starts everything that belongs to the machine (GNOME Shell, the bus, the apps, `claude`) through `flatpak-spawn --host`. The bus and the control socket are in `$XDG_RUNTIME_DIR/golem`, which both sides see.

## Input

Clicks and keys are sent to Mutter as absolute pointer motion, button and keysym events. Text is typed keysym by keysym, with Unicode keysyms for characters outside Latin-1, so the keyboard layout does not matter.

Two quirks of a fresh session are worked around at start: the pointer begins in the top-left hot corner, where the first move would open the overview, so it is moved to the centre; and Mutter drops the first key event of a new virtual keyboard, so a lone Shift is sent.

## Screen

Frames arrive over PipeWire (BGRx, at most 30 per second). Mutter only sends a frame when the screen changes, which is how `golem act` knows the screen has settled: once frames stop coming for 120 ms, or after 350 ms without any change, or after 3 s. The last 50 screenshots are kept in `$XDG_RUNTIME_DIR/golem/shots`.

## Accessibility tree

`golem elements` asks the AT-SPI registry of the hidden session for the app with the active window, then walks its tree level by level with concurrent D-Bus calls. It keeps what an agent can act on or read: elements with an action or editable text, and named headings, labels, paragraphs and the like. Hidden elements and background browser tabs are left out. Browsers fill a page's tree in lazily, so the walk is repeated while the element count still grows.

## Stopping

`golem down` sends `SIGTERM` to every process whose environment points at the hidden Wayland display and waits up to 5 s, so that a browser saves its session, before the compositor stops.

## Logs

`~/.local/state/golem/daemon.log`, `shell.log` and `apps.log`.
