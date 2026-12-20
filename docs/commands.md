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
| `type "text"` | type text; `\n` is Enter, `\t` Tab, `\"` a quote. Any Unicode character works, whatever the keyboard layout |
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
