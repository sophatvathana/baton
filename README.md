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

## Install

### Linux (Omarchy / Hyprland)

```sh
packaging/linux/install.sh          # builds, installs to ~/.local/bin, enables user services
```

It prints the one-time `sudo` steps it needs, but never runs them itself:

```sh
sudo cp packaging/linux/60-baton.rules /etc/udev/rules.d/ && sudo udevadm control --reload && sudo udevadm trigger   # keyboards/mice, uinput, DDC
sudo cp packaging/linux/baton-i2c-dev.conf /etc/modules-load.d/
```

Optional Waybar module: see `packaging/linux/waybar-module.jsonc`.

### macOS

```sh
brew install m1ddc                  # monitor control on Apple Silicon
packaging/macos/install.sh          # builds Baton.app, signs it, installs LaunchAgents
```

Then grant **Accessibility** to `/Applications/Baton.app/Contents/MacOS/batond` (System Settings → Privacy & Security). Grant **Input Monitoring** only if the Mac's own keyboard should also control the PC.

> macOS ties these permissions to the code signature. With ad-hoc signing, every rebuild needs the permissions granted again. Run `packaging/macos/make-signing-cert.sh` once (before `install.sh`): it creates a self-signed "Baton Local" identity in its own keychain, and `install.sh` signs with it from then on, so permissions survive updates. macOS lists the permission under **Baton**, not batond.

### Starting automatically

Both installers start the background service (`batond`) and the tray at login: a systemd user service on Linux, a LaunchAgent on macOS. It is restarted if it crashes, but stays stopped after **Stop Background Service**. Opening the tray or Baton.app also starts it if it isn't running, and the tray menu has **Start Baton** when it is down.

## First run

1. On each machine, while that machine is on screen: `baton init --name pc` (or `--name mac`). This records its monitor input code (for example HDMI-1 `0x11` or USB-C `0x1b`).
2. Run `baton pair` on both machines. Check that both show the same code, then accept on both.
3. Run `baton doctor` and fix anything marked ✗.
4. Press `Ctrl+Alt+Space`.

## Everyday commands

```sh
baton status                 # who is active, peers, latency, warnings
baton switch [mac]           # switch (next machine if no name given)
baton monitor mac            # only the monitor; keyboard stays here
baton pause | resume         # stop forwarding entirely
baton clip history | restore <id> | pause | resume
baton ddc get | set 0x1b | detect
baton brightness 60
baton-ui settings            # settings window
```

## Configuration (`~/.config/baton/config.toml`)

```toml
name = "pc"
listen = "0.0.0.0:24801"        # or "100.x.y.z:24801" to accept only via Tailscale
discovery = true

[input]
capture = true                  # this machine has the keyboard and mouse
exclude_devices = []

[pointer]                       # applies to input this machine *receives*
speed = 1.0
acceleration = false            # true is recommended on the Mac
invert_scroll = false

[remap]                         # applies to keys this machine receives
# LEFTCTRL = "LEFTMETA"         # PC keyboard on a Mac: Ctrl+C → Cmd+C
# LEFTMETA = "LEFTCTRL"

[hotkeys]
switch_next = "Ctrl+Alt+Space"
emergency = "LeftShift+RightShift+Escape"
pause = ""
[hotkeys.switch_to]
pc = "Ctrl+Alt+1"
mac = "Ctrl+Alt+2"

[[display]]
name = "main"                   # same name on both machines
bus = 5                         # Linux: ddcutil I2C bus. macOS: m1ddc display number
input = 0x11                    # this machine's input on that display
sender = "source"               # source | target | initiator | none
# set_command = "ddcutil --bus {bus} setvcp 60 {code_hex}"

[clipboard]
enabled = true
text = true
html = true
images = true
files = true
max_size_mb = 64
history = 30
skip_secrets = true

[osd]
enabled = true

[hooks]                         # env: BATON_ACTIVE, BATON_PREVIOUS, BATON_SELF
# on_activate = "wpctl set-default 42"

[[peer]]                        # written by `baton pair`
name = "mac"
fingerprint = "…"
# address = "192.168.100.20"
```

`baton reload` (or Save in the settings window) applies changes. Changes to the name, listen address, capture and clipboard on/off take effect after restarting batond.

## How it works

- **One actor per machine.** Network links, capture threads, the clipboard watcher, the IPC socket and a 1 s ticker all send messages to a single task that owns the state. The CLI, tray and settings window talk to it over a Unix socket (newline-delimited JSON).
- **Input routing.** On Linux every keyboard and mouse is grabbed with `EVIOCGRAB`. Local input is re-emitted through a virtual "Baton Keyboard/Pointer", so Baton sees everything first. The router runs on its own thread and never waits for the daemon, so local typing keeps working even if the daemon stalls. On macOS a `CGEventTap` does the same job.
- **Who is active.** Each switch carries a sequence number. Every machine adopts the highest one, so they converge after reconnects.
- **Protocol.** A QUIC control stream, a dedicated input stream (so a large clipboard transfer never delays keystrokes) and one stream per clipboard item. Frames are length-prefixed postcard.

## Tests

```sh
cargo test --workspace
```

The tests include unit tests for the protocol, hotkeys, keymaps, clipboard, config and the router, and an integration suite that runs **two real daemons over QUIC** with fake devices. The suite covers switching, input delivery, clipboard both ways, secret filtering, no stuck keys, failover when the other machine disappears, pairing codes, and rejection of unpaired machines.

## Known limits

- The macOS backend type-checks but has not been run on a Mac yet. Linking and runtime behaviour need checking there.
- Clipboard transfer is eager: an item is sent when it is copied, not when it is pasted. The size limit protects the network.
- Linux clipboard needs a compositor with the data-control protocol (Hyprland, Sway, KDE all have it). X11-only sessions are not supported.
- Touchpads and tablets on the Linux side are not grabbed. Media keys on separate "Consumer Control" devices stay local.
- macOS 15.4+ may ask whether Baton may read the clipboard. Choose "Always allow".
- Some monitors ignore DDC from an input that isn't on screen. The default `sender = "source"` avoids this.
