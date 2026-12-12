//! systemd user-service management for unattended operation on a Pi.

use crate::config::Config;
use crate::util::{home_dir, which};
use anyhow::{Context, Result};
use std::path::PathBuf;
use std::process::Command;

pub fn unit_path() -> PathBuf {
    home_dir().join(".config/systemd/user/t3.service")
}

pub fn install(config: &Config, connect: bool, lan: bool) -> Result<()> {
    let exe = std::env::current_exe().context("resolve current executable")?;
    let mut args = vec![
        "serve".to_string(),
        "--base-dir".to_string(),
        config.base_dir.to_string_lossy().to_string(),
        "--port".to_string(),
        config.port.to_string(),
        "--host".to_string(),
        config.host.clone(),
    ];
    if lan || config.lan {
        args.push("--lan".into());
    }
    if connect {
        args.push("--connect".into());
    }
    let exec = format!(
        "{} {}",
        shell_quote(&exe.to_string_lossy()),
        args.iter()
            .map(|a| shell_quote(a))
            .collect::<Vec<_>>()
            .join(" ")
    );
    // The service cgroup contains the server *and* its harness children. The
    // 100 MiB budget is for the server process; the unit cap is a safety net for
    // the whole turn. Override with T3_SERVICE_MEMORY_MAX / _HIGH (empty = omit).
    let memory_high = std::env::var("T3_SERVICE_MEMORY_HIGH").unwrap_or_else(|_| "320M".into());
    let memory_max = std::env::var("T3_SERVICE_MEMORY_MAX").unwrap_or_else(|_| "450M".into());
    let memory_lines = format!(
        "{}{}",
        if memory_high.trim().is_empty() {
            String::new()
        } else {
            format!("MemoryHigh={memory_high}\n")
        },
        if memory_max.trim().is_empty() {
            String::new()
        } else {
            format!("MemoryMax={memory_max}\n")
        }
    );
    let unit = format!(
        "[Unit]\n\
         Description=t1.73code environment server\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={exec}\n\
         Environment=T3_SERVICE=1\n\
         Restart=always\n\
         RestartSec=3\n\
         {memory_lines}OOMPolicy=continue\n\
         Nice=5\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    );
    let path = unit_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, unit)?;
    println!("Wrote {}", path.display());

    if which("systemctl").is_none() {
        println!("systemctl not found; unit written but not enabled.");
        println!(
            "Copy it to a systemd user unit on the host and run: systemctl --user enable --now t3"
        );
        return Ok(());
    }
    run_systemctl(&["daemon-reload"])?;
    let enabled = Command::new("systemctl")
        .args(["--user", "enable", "--now", "t3"])
        .status();
    match enabled {
        Ok(status) if status.success() => {
            println!("Service enabled and started.");
        }
        Ok(status) => {
            println!(
                "systemctl exited with {status}. The unit is installed at {}",
                path.display()
            );
            println!("If this is a headless host, run: sudo loginctl enable-linger $USER");
        }
        Err(e) => println!("could not run systemctl: {e}"),
    }
    Ok(())
}

pub fn status() -> Result<()> {
    if which("systemctl").is_none() {
        println!("systemctl not found. Unit path: {}", unit_path().display());
        return Ok(());
    }
    let status = Command::new("systemctl")
        .args(["--user", "status", "t3", "--no-pager"])
        .status()?;
    let _ = status;
    Ok(())
}

pub fn restart() -> Result<()> {
    if which("systemctl").is_none() {
        anyhow::bail!("systemctl not found");
    }
    let status = Command::new("systemctl")
        .args(["--user", "restart", "t3"])
        .status()?;
    if !status.success() {
        anyhow::bail!("systemctl restart failed ({status})");
    }
    println!("Service restarted.");
    Ok(())
}

pub fn uninstall() -> Result<()> {
    if which("systemctl").is_some() {
        let _ = Command::new("systemctl")
            .args(["--user", "disable", "--now", "t3"])
            .status();
        let _ = run_systemctl(&["daemon-reload"]);
    }
    let path = unit_path();
    match std::fs::remove_file(&path) {
        Ok(_) => println!("Removed {}", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn run_systemctl(args: &[&str]) -> Result<()> {
    let status = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .status()?;
    if !status.success() {
        anyhow::bail!("systemctl --user {} failed", args.join(" "));
    }
    Ok(())
}

fn shell_quote(s: &str) -> String {
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_./:@%+=,".contains(c))
    {
        return s.to_string();
    }
    format!("\"{}\"", s.replace('"', "\\\""))
}
