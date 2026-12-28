---
name: golem
description: Drive a graphical app (GTK, GNOME, Firefox, Electron...) on a Linux machine through golem, a hidden GNOME desktop controlled from the shell. Use when a task needs clicking, typing or looking at a GUI ("open X and click Y", "fill in this form in the app", "test the interface", "look at what it shows") and no API, CLI or browser tool already does the job. It runs in its own invisible desktop, so it never touches the user's mouse or screen and works while their session is locked.
---

# golem

`golem` runs a headless GNOME Shell with a 1280x800 virtual screen, on its own D-Bus bus. A daemon keeps it alive between calls; the first command starts it (under 1 s).

## Loop

1. `golem run PROG [ARGS...]` launches an app inside the hidden desktop. Give it 1-2 s to map, then look.
2. `golem shot` prints a PNG path. Read it with the Read tool to see the screen.
3. `golem act CMD...` runs commands, waits until the screen stops changing, then prints a new screenshot path. Read it before the next step.

Put several commands in one `act` when you already know the steps (`golem act 'click 400 300' 'type "hello"' 'press enter'`): one round trip instead of three. A round trip costs about 0.2 s plus your own turn.

`golem shot X Y W H` crops a region to read small text. Coordinates are always full-screen pixels of the 1280x800 shot.

## Elements first, pixels second

`golem elements [APP]` lists the buttons, fields, links, headings and text of the active app (or of the app whose name contains APP) as numbered lines, in about 40 ms (300 ms for a browser page):

```
#9 button "7"
#23 combo box "Search with Google or enter address" value="example.com" editable
#41 paragraph "This domain is for use in documentation examples..."
```

Prefer it to a screenshot when the app exposes a good tree (GTK/GNOME apps, Firefox, Chrome): it reads text exactly and costs far fewer tokens. Then act on numbers: `press #9` runs the element's action, `type #23 "text"` replaces a field's text directly, `focus #23` gives it focus (then `press enter`). A number refers to the last listing; if the element changed, golem refuses and asks for a new listing. `--hidden` adds elements scrolled out of view (a link below the fold can be pressed without scrolling); `--all` lists every node. Fall back to screenshots and coordinates for canvas content, images, or apps with a poor tree.

## Commands

```
click X Y [left|right|middle] [xN]    double X Y    right X Y    move X Y
drag X1 Y1 X2 Y2    scroll X Y DX DY   (notches, DY > 0 scrolls down)
type "text"         (\n for Enter, \" for a quote; a character the layout lacks is dropped, then use type #N)
press KEY[+KEY...]  (ctrl, shift, alt, super, enter, tab, esc, backspace, delete, up, f5, a...)
wait MS
press #N    focus #N    type #N "text"
wait-for "text" [MS]    wait-gone "text" [MS]    wait-for idle [MS]
```

## Waiting

Never guess a delay with `wait 3000` after a click that loads something. `wait-for "text"` returns as soon as a visible element of the active app has that text (case-insensitive) in its name or value, and prints the matching `#N` line; in a browser only the page content counts, not the tab title or the address bar. `wait-gone "text"` waits for it to disappear (a spinner, a "Loading..." label, a dialog). Both give up after 15 s by default, or MS, with an error that stops the `act`. The elements they saw last become the `#N` targets, so a `press #N` can follow in the same `act`:

```
golem act --no-shot 'press #57' 'wait-for "Use this payment method"'
golem act 'press ctrl+l' 'type "https://en.wikipedia.org\n"' 'wait-for "Welcome to Wikipedia"'
```

`wait-for idle` waits until the screen has not repainted for 300 ms, for canvas apps or pages without a text to wait on. Keep `wait MS` for short pauses between keystrokes (per-digit code boxes).

`golem act --no-shot ...` skips the screenshot. `golem act -` reads commands from stdin.

On a site that checks for bots (captcha, "unusual activity" page, login that keeps failing), use `golem act --human ...`: curved pointer moves, held clicks and uneven typing, at about 0.3 s per click. Element commands (`press #N`, `type #N`) stay instant, so on such sites prefer clicks and `type "text"`.

## The user's own desktop

`golem --live` runs the same commands on the real desktop. Use it only when the user asks for something on their own screen or in an app already open there; the hidden desktop stays the default.

- `golem --live windows` lists the open windows, on every workspace. `golem --live act 'window "Slack"'` (or `window N`) brings one to the front and makes its screen the current one; `screen N` picks a screen. Coordinates are those of the current screen.
- The first call opens GNOME's permission dialog on the user's screen and waits 100 s for the answer: tell them before running it. If they refuse, or stop the sharing later, do not try again without asking.
- The mouse and keyboard are shared with the user. Prefer `press #N` and `type #N`, which need neither, check the active window before typing, and never send, delete or buy anything there without a yes.
- Screenshots show private content: only look at the window the task needs.
- Run `golem --live down` when finished.

## Things to know

- Before typing text, make sure a text field has focus (click it first). Web apps such as Jira, Gmail or GitHub treat stray letters as shortcuts: `c` opens Jira's create form.
- A browser refuses a profile that is already open on the user's own desktop. Use a dedicated profile (`firefox --no-remote --profile ~/.cache/golem-firefox URL`; for a Flatpak, put it under `~/.var/app/<app id>/`, which the sandbox can reach). The first launch shows welcome dialogs: close them. The user's everyday profile works too, once their own browser is closed: ask them first.
- Single-instance apps (Slack, Teams, VS Code) may open on the user's real desktop instead. Do not launch them here without asking.
- The hidden session has no keyring and no online accounts on purpose: apps that need saved passwords will ask for a login.
- `golem env` prints the variables that put any other program in the hidden desktop.
- `golem down` stops the desktop and every app in it. Stop it when the task is finished.
- Logs: `~/.local/state/golem/{daemon,shell,apps}.log`.
