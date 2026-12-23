# Starting the computer: slow start, a failed service, the boot menu, the encrypted disk

Look with system_status topic boot (time to start, what the login screen waited for, the slowest units) and services (failed units). The boot loader is systemd-boot; systems installed with Labyrinth OS 1.0 or 1.1 keep GRUB, and have no `/etc/kernel/cmdline`.

Checks, in order:
1. A failed service: its name in the services topic; `journalctl -b -u <name> -n 40` says why. Restarting is `sudo systemctl restart <name>` (operator). A service of something no longer used can be disabled by the operator; never disable security services (Heimdall, the firewall).
2. Slow start: the critical chain shows what the login screen waited for. A network wait (`NetworkManager-wait-online`) or a disk check are usual; a missing disk in /etc/fstab waits 90 s: that line needs `nofail` or removing (operator, with care).
3. The boot menu (another kernel or system): systemd-boot hides it; hold the space bar while the computer starts. GRUB with an error or "press any key" first (a damaged menu file): the operator runs `sudo grub-mkconfig -o /boot/grub/grub.cfg`.
4. Broken since an update: "Older version" in that menu (GRUB: its snapshots) starts the system from before it, read-only. To go back for good, from a normal start: `run0 labyrinth-rollback last-update` and a restart; `run0 labyrinth-rollback undo` takes it back.
5. Not even that starts: the Labyrinth USB stick's entry "Labyrinth OS rescue" repairs either boot loader, goes back to a snapshot or opens a shell.
6. The encryption password is refused: systemd-boot's start takes it in the keyboard layout chosen at the installation; in GRUB, type it as its keys would be on a US keyboard.
7. The system drops to an emergency shell: often an fstab entry or a disk UUID that changed. Do not guess at disk commands from here; give the operator the `journalctl -xb` errors and the fstab lines.

Proof: the boot topic shows the login screen waiting for nothing unusual, and no failed services.
