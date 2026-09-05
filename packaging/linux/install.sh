#!/usr/bin/env bash
# Build Baton and install it for the current user. Never runs sudo itself; prints the commands instead.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo build --release
mkdir -p ~/.local/bin ~/.config/systemd/user
install -m755 target/release/{batond,baton,baton-ui} ~/.local/bin/
install -m644 packaging/linux/batond.service packaging/linux/baton-ui.service ~/.config/systemd/user/
systemctl --user daemon-reload
[ -f ~/.config/baton/config.toml ] || ~/.local/bin/baton init
systemctl --user enable --now batond.service baton-ui.service
echo
echo "Installed. One-time system setup (needs sudo):"
id -nG | grep -qw input || echo "  sudo usermod -aG input \$USER          # read keyboards/mice; log out and in afterwards"
[ -f /etc/udev/rules.d/60-baton.rules ] || echo "  sudo cp packaging/linux/60-baton.rules /etc/udev/rules.d/ && sudo udevadm control --reload && sudo udevadm trigger"
[ -f /etc/modules-load.d/baton-i2c-dev.conf ] || echo "  sudo cp packaging/linux/baton-i2c-dev.conf /etc/modules-load.d/"
echo
echo "Then: baton doctor, and baton pair (on both machines)."
