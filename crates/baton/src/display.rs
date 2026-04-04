//! Monitor control over DDC/CI. Linux uses `ddcutil`, macOS uses `m1ddc`; both can be overridden.

use crate::config::DisplayConfig;
use anyhow::{bail, Context, Result};
use std::time::Duration;
use tokio::process::Command;

pub const VCP_INPUT: u8 = 0x60;
pub const VCP_BRIGHTNESS: u8 = 0x10;

pub fn input_name(code: u16) -> &'static str {
    match code {
        0x01 => "VGA-1",
        0x03 => "DVI-1",
        0x0f => "DisplayPort-1",
        0x10 => "DisplayPort-2",
        0x11 => "HDMI-1",
        0x12 => "HDMI-2",
        0x1b => "USB-C",
        _ => "input",
    }
}

async fn run(program: &str, args: &[String]) -> Result<String> {
    let fut = Command::new(program).args(args).kill_on_drop(true).output();
    let out = tokio::time::timeout(Duration::from_secs(8), fut)
        .await
        .with_context(|| format!("{program} timed out"))?
        .with_context(|| format!("running {program} (is it installed?)"))?;
    if !out.status.success() {
        bail!(
            "{program} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

async fn run_shell(cmd: &str) -> Result<String> {
    run("sh", &["-c".to_string(), cmd.to_string()]).await
}

fn linux_bus_args(d: &DisplayConfig) -> Vec<String> {
    match d.bus {
        Some(b) => vec!["--bus".into(), b.to_string()],
        None => vec![],
    }
}

fn mac_display_args(d: &DisplayConfig) -> Vec<String> {
    match d.bus {
        Some(b) => vec!["display".into(), b.to_string()],
        None => vec![],
    }
}

pub async fn set_vcp(d: &DisplayConfig, vcp: u8, value: u16) -> Result<()> {
    if vcp == VCP_INPUT {
        if let Some(cmd) = &d.set_command {
            let cmd = cmd
                .replace("{code}", &value.to_string())
                .replace("{code_hex}", &format!("0x{value:02x}"))
                .replace("{bus}", &d.bus.map(|b| b.to_string()).unwrap_or_default());
            run_shell(&cmd).await?;
            return Ok(());
        }
    }
    if cfg!(target_os = "macos") {
        let what = match vcp {
            VCP_INPUT => "input",
            VCP_BRIGHTNESS => "luminance",
            _ => bail!("unsupported VCP 0x{vcp:02x} on macOS"),
        };
        let mut args = mac_display_args(d);
        args.extend(["set".into(), what.into(), value.to_string()]);
        run("m1ddc", &args).await?;
    } else {
        let mut args = linux_bus_args(d);
        args.extend(["--noverify".into(), "setvcp".into(), format!("{vcp:x}"), format!("0x{value:x}")]);
        run("ddcutil", &args).await?;
    }
    Ok(())
}

pub async fn get_vcp(d: &DisplayConfig, vcp: u8) -> Result<u16> {
    if cfg!(target_os = "macos") {
        let what = match vcp {
            VCP_INPUT => "input",
            VCP_BRIGHTNESS => "luminance",
            _ => bail!("unsupported VCP 0x{vcp:02x} on macOS"),
        };
        let mut args = mac_display_args(d);
        args.extend(["get".into(), what.into()]);
        let out = run("m1ddc", &args).await?;
        return out.trim().parse::<u16>().with_context(|| format!("unexpected m1ddc output: {out}"));
    }
    let mut args = linux_bus_args(d);
    args.extend(["getvcp".into(), format!("{vcp:x}"), "--brief".into()]);
    let out = run("ddcutil", &args).await?;
    parse_brief(&out).with_context(|| format!("unexpected ddcutil output: {out}"))
}

/// Parses `VCP 60 SNC x11` (non-continuous) or `VCP 10 C 50 100` (continuous).
fn parse_brief(out: &str) -> Option<u16> {
    let line = out.lines().find(|l| l.starts_with("VCP "))?;
    let parts: Vec<&str> = line.split_whitespace().collect();
    match parts.get(2)? {
        &"SNC" | &"CNC" => u16::from_str_radix(parts.get(3)?.trim_start_matches('x'), 16).ok(),
        &"C" => parts.get(3)?.parse().ok(),
        _ => None,
    }
}

pub async fn set_input(d: &DisplayConfig, code: u16) -> Result<()> {
    set_vcp(d, VCP_INPUT, code).await
}

pub async fn get_input(d: &DisplayConfig) -> Result<u16> {
    // Mask off the high byte some monitors set (e.g. 0x0f11 on some Dells).
    Ok(get_vcp(d, VCP_INPUT).await? & 0xff)
}

/// Human-readable list of monitors (for `baton ddc detect`).
pub async fn detect() -> Result<String> {
    if cfg!(target_os = "macos") {
        run("m1ddc", &["display".into(), "list".into()]).await
    } else {
        run("ddcutil", &["detect".into(), "--brief".into()]).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ddcutil_brief() {
        assert_eq!(parse_brief("VCP 60 SNC x11\n"), Some(0x11));
        assert_eq!(parse_brief("VCP 10 C 75 100\n"), Some(75));
        assert_eq!(parse_brief("garbage"), None);
    }
}
