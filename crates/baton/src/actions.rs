//! Side effects that run outside the daemon: on-screen notices and user hooks.

use crate::config::{HooksConfig, OsdConfig};
use tokio::process::Command;

fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|p| p.join(program).is_file()))
        .unwrap_or(false)
}

fn spawn_shell(cmd: &str, env: &[(&str, &str)]) {
    let mut c = Command::new("sh");
    c.arg("-c").arg(cmd);
    for (k, v) in env {
        c.env(k, v);
    }
    match c.spawn() {
        Ok(mut child) => {
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
        }
        Err(e) => tracing::warn!("failed to run '{cmd}': {e}"),
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Brief on-screen notice ("→ mac"). Linux: swayosd (Omarchy) or notify-send. macOS: Notification Center.
pub fn osd(cfg: &OsdConfig, text: &str) {
    if !cfg.enabled {
        return;
    }
    if let Some(cmd) = &cfg.command {
        spawn_shell(&cmd.replace("{text}", &shell_quote(text)), &[]);
        return;
    }
    let q = shell_quote(text);
    let cmd = if cfg!(target_os = "macos") {
        let esc = text.replace('\\', "\\\\").replace('"', "\\\"");
        format!("osascript -e {}", shell_quote(&format!("display notification \"{esc}\" with title \"Baton\"")))
    } else if which("swayosd-client") {
        format!("swayosd-client --custom-message {q} --custom-icon video-display")
    } else if which("notify-send") {
        format!("notify-send -a Baton -t 900 -h string:x-canonical-private-synchronous:baton Baton {q}")
    } else {
        return;
    };
    spawn_shell(&cmd, &[]);
}

pub fn hooks(cfg: &HooksConfig, me: &str, active: &str, previous: &str) {
    let env = [("BATON_ACTIVE", active), ("BATON_PREVIOUS", previous), ("BATON_SELF", me)];
    if let Some(cmd) = &cfg.on_switch {
        spawn_shell(cmd, &env);
    }
    if active == me && previous != me {
        if let Some(cmd) = &cfg.on_activate {
            spawn_shell(cmd, &env);
        }
    }
    if previous == me && active != me {
        if let Some(cmd) = &cfg.on_deactivate {
            spawn_shell(cmd, &env);
        }
    }
}
