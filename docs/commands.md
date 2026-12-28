# Commands

`golem act` runs commands in order and stops at the first one that fails. Pass one command per argument, or several lines in one argument; `-` reads them from stdin. Without `--no-shot`, it then waits until the screen stops changing (at most 3 s) and prints the path of a new screenshot.

Coordinates are pixels of the screenshot, 1280x800 by default (`--size WxH` when the desktop starts).

## Pointer

| Command | |
|---|---|
| `move X Y` | move the pointer |
| `click X Y [left\|right\|middle] [xN]` | click, N times |
| `double X Y`, `right X Y` | double click, right click |
| `drag X1 Y1 X2 Y2` | drag with the left button |
| `scroll X Y DX DY` | scroll by notches; `DY > 0` scrolls down |

## Keyboard

| Command | |
|---|---|
| `type "text"` | type text; `\n` is Enter, `\t` Tab, `\"` a quote. Characters that the current keyboard layout cannot type are dropped: use `type #N "text"` for those |
| `press KEY[+KEY...]` | press a key or a combination: `ctrl+l`, `shift+tab`, `alt+f4`, `super`, `enter`, `esc`, `backspace`, `delete`, `up`, `pagedown`, `f5`, `a`... |

## Elements

`golem elements` numbers the elements of the active app; these commands act on those numbers without coordinates. golem checks that the element still has the same name and role before acting, and refuses otherwise.

| Command | |
|---|---|
| `press #N` | run the element's main action (click a button, follow a link, toggle a box) |
| `focus #N` | give it the keyboard focus |
| `type #N "text"` | replace the text of a field; falls back to focus and typing when the app does not allow setting it |

## Waiting

| Command | |
|---|---|
| `wait MS` | sleep |
| `wait-for "text" [MS]` | until a visible element of the active app has that text in its name or value, case-insensitive; prints its `#N` line |
| `wait-gone "text" [MS]` | until no visible element has it any more |
| `wait-for idle [MS]` | until the screen has not repainted for 300 ms |

`MS` defaults to 15000; past it the command fails. In a browser, `wait-for` only looks at the page content, since the window title and the tab show the new title before the page is there. The elements seen by the last poll become the `#N` targets, so `wait-for "Save"` can be followed by `press #N` in the same `act` once you know the number.

## Your own desktop

With `golem --live`, coordinates and screenshots are those of the current screen: at first the one with the active window, then the one of the last `window` or `screen` command.

| Command | |
|---|---|
| `window N` | bring window N of `golem --live windows` to the front, and make its screen the current one |
| `window "text"` | same, for the most recently used window whose app name, or else title, has that text |
| `screen N` | make screen N of `golem --live status` the current one |

`golem --live run` starts an app in your session, and the app stays open after `golem --live down`.

## Human pace

By default the pointer jumps straight to its target and keys follow each other with no delay: a page sees a single `mousemove` before a click. Bot checks (reCAPTCHA v3, Turnstile, DataDome...) score exactly that, so `golem act --human ...` (or `GOLEM_HUMAN=1`) moves and types like a person:

- the pointer follows a bent curve from where it was, reaching top speed in the first third and slowing down over the rest, in about 150 to 1100 ms depending on the distance; positions come every 7 to 10 ms, a long move sometimes hesitates for a moment, and a far target is sometimes overshot then corrected;
- a click lands a pixel or two off, after a short pause, and the button stays down 50 to 110 ms;
- keys stay down 25 to 70 ms, with 45 to 140 ms between them and longer pauses after a space or punctuation; uppercase letters get their own Shift press;
- scroll notches come one at a time.

It costs about 0.3 s per click and 0.1 s per typed character. `press #N`, `focus #N` and `type #N` go through the accessibility tree and stay instant; `type #N` falls back to human typing when the field refuses the text. Characters that need Shift on the current layout other than uppercase letters (`.` on AZERTY, for instance) still get Shift in the same instant as the key.
