# The desktop: top bar, dock, windows, the login or lock screen

The desktop is Yggdrasil on its own compositor; the login screen is greetd with yggdrasil-greeter. The desktop's log: `journalctl -b --user -t yggdrasil-compositor-session -t yggdrasil-compositor`.

Checks, in order:
1. The top bar or dock is gone (the dock is on the main display only, or on Auto-hide): `systemctl --user status 'app-yggdrasil\x2dpanel@autostart.service'`. Not running: the operator runs `systemctl --user restart 'app-yggdrasil\x2dpanel@autostart.service'`. Crashing: crash_detail yggdrasil-panel.
2. The operator's own shortcut or monitor setting does nothing: the desktop's log names the file (`shortcuts.conf`, `monitors.lua` in `~/.config/yggdrasil`) and what it cannot use.
3. A new app is not in the start menu at once: the app's .desktop file may be hidden (`NoDisplay=true`) or for another desktop (`OnlyShowIn`).
4. A window cannot be found: it may be minimized (Super+Shift+M shows the minimized ones) or on another desktop (Super+Ctrl+Left and Right).
5. The screen dims or locks too soon or never: Settings > Power (dim, screen off, lock). A video playing holds the dimming off on purpose.
6. The login screen does not come up: from another console (Ctrl+Alt+F3, sign in) `systemctl status greetd` and `journalctl -b -u greetd`; `yggdrasil-safe session` starts Safe Mode there. Never remove the login screen to "fix" a login: a broken one is repaired, not bypassed.
7. Signing in returns to the login screen, or shows a broken desktop: F2 there chooses Safe-Mode or Safe-Mode w/ Network (the same password): the desktop that last worked, with default settings. Its menu undoes the last update, sets the desktop's settings aside or opens a terminal (for the log). A full disk is a common cause (the disk section).
8. Logging out ends in "Couldn't log out": the program named there ("Still open: ...") did not close, most often to ask about saving. Answer it, then try again.

Proof: the operator sees the bar, the window, or the login working.
