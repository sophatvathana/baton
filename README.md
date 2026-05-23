# Baton

**One desk, two machines, one key.** Baton passes the baton (keyboard, mouse, monitor and clipboard) between a Linux PC and a Mac that share one monitor. Press a hotkey: the monitor switches input over DDC/CI, your keyboard and mouse start driving the other machine, and the clipboard follows you.

```
   Linux PC (keyboard + mouse)                      Mac
 ┌──────────────────────────────┐            ┌──────────────────────────┐
 │ batond                       │   QUIC +   │ batond                   │
 │  evdev grab ─► router ───────┼── TLS 1.3 ─┼─► CGEventPost            │
 │  hotkeys / emergency key     │  (pinned)  │                          │
 │  Wayland clipboard ◄─────────┼────────────┼─► NSPasteboard           │
 │  ddcutil ─────────┐          │            │  m1ddc ──────┐           │
 └───────────────────┼──────────┘            └──────────────┼───────────┘
                     └────────── one monitor (DDC/CI) ──────┘
```

## Features

| Area | What you get |
|---|---|
| Switching | `Ctrl+Alt+Space` cycles machines; per-machine hotkeys; mouse buttons (`Mouse4`) work as hotkeys too; switch from the tray, CLI or Waybar |
| Monitor | Switches input over DDC/CI on every switch; learns each machine's input code; the machine on screen sends the command (most reliable), falling back to the other one; multiple displays; brightness |
| Input | Exclusive grab with passthrough: hotkeys are swallowed, a key's release always goes where its press went (**no stuck keys**), hotplug, mouse acceleration and speed, scroll inversion, key remapping (Ctrl ↔ Cmd preset) |
| Safety | Emergency key `LeftShift+RightShift+Escape` always takes control back; if the network drops, input returns home within about 2 s; if batond crashes, the kernel releases the grab immediately |
| Clipboard | Text, rich text (HTML), images (PNG; macOS TIFF converted), files and folders; password-manager secrets never leave the machine; no ping-pong; history in the tray (memory only) |
| Network | QUIC with TLS 1.3, mutual certificates pinned at pairing; 6-digit code comparison so pairing can't be intercepted; mDNS discovery; fixed addresses or Tailscale IPs |
| UI | Tray / menu-bar icon (colour shows state) with a quick menu; egui settings window; on-screen notice (swayosd on Omarchy); Waybar module; `baton` CLI; hooks on switch |

Work in progress.
