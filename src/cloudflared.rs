//! Managed cloudflared installation.
//!
//! `t3 connect` should work on a fresh Pi without the user hunting for a
//! standalone binary. We download Cloudflare's official static build into
//! `<base-dir>/tools/cloudflared`, verify the pinned SHA-256, and reuse it.
//!
//! The binary is ~38–40 MB on disk and roughly 25 MB RSS while a quick tunnel
//! is open. Set `T3_CLOUDFLARED_BIN` to use a local install, or
//! `T3_CLOUDFLARED_URL` (+ optional `T3_CLOUDFLARED_SHA256`) for a mirror.

use crate::util::{hex, which};
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub const VERSION: &str = "2026.12.0";

const ARM64_URL: &str =
    "https://github.com/cloudflare/cloudflared/releases/download/2026.12.0/cloudflared-linux-arm64";
const ARM64_SHA: &str = "113022beb797eb4bb1fa4a32f451aac7ea013dbfad1a55ee22b59c424bf2d373";
const AMD64_URL: &str =
    "https://github.com/cloudflare/cloudflared/releases/download/2026.12.0/cloudflared-linux-amd64";
const AMD64_SHA: &str = "55a73f40dfac9bee4a3bde83d8e8ff9364ba35816c4921adca949dc4fb9ba3ef";

pub fn managed_path(base_dir: &Path) -> PathBuf {
    base_dir.join("tools").join("cloudflared")
}

/// Current executable, if any, without touching the network.
pub fn find(base_dir: &Path) -> Option<PathBuf> {
    if let Ok(bin) = std::env::var("T3_CLOUDFLARED_BIN") {
        if !bin.trim().is_empty() {
            let path = PathBuf::from(bin);
            return is_executable(&path).then_some(path);
        }
    }
    if let Some(path) = which("cloudflared") {
        return Some(path);
    }
    let managed = managed_path(base_dir);
    is_executable(&managed).then_some(managed)
}

/// Install or return the existing cloudflared path.
pub async fn ensure(base_dir: &Path) -> Result<PathBuf> {
    if let Ok(bin) = std::env::var("T3_CLOUDFLARED_BIN") {
        if !bin.trim().is_empty() {
            let path = PathBuf::from(bin);
            if !is_executable(&path) {
                bail!(
                    "T3_CLOUDFLARED_BIN points at `{}`, which is not executable",
                    path.display()
                );
            }
            return Ok(path);
        }
    }
    if let Some(path) = find(base_dir) {
        return Ok(path);
    }

    let (url, expected_sha) = download_target()?;
    let dest = managed_path(base_dir);
    let tools_dir = dest.parent().context("managed path has no parent")?;
    std::fs::create_dir_all(tools_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(tools_dir, std::fs::Permissions::from_mode(0o700));
    }

    let tmp = dest.with_extension(format!("tmp.{}", crate::util::random_hex(4)));
    println!(
        "Installing cloudflared {VERSION} for {} → {}",
        std::env::consts::ARCH,
        dest.display()
    );
    let result = download(&url, &tmp).await;
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }

    let actual = hash_file(&tmp).await?;
    match expected_sha {
        Some(expected) if !crate::util::secret_eq(&actual, &expected) => {
            let _ = std::fs::remove_file(&tmp);
            bail!("cloudflared checksum mismatch: expected {expected}, got {actual}");
        }
        None => {
            println!("Warning: custom cloudflared URL has no pinned checksum; got sha256 {actual}");
        }
        _ => {}
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&tmp, &dest)
        .with_context(|| format!("move cloudflared into {}", dest.display()))?;
    println!("cloudflared installed at {}", dest.display());
    Ok(dest)
}

fn download_target() -> Result<(String, Option<String>)> {
    if let Ok(url) = std::env::var("T3_CLOUDFLARED_URL") {
        if !url.trim().is_empty() {
            let sha = std::env::var("T3_CLOUDFLARED_SHA256")
                .ok()
                .filter(|s| !s.trim().is_empty());
            return Ok((url, sha));
        }
    }
    match std::env::consts::ARCH {
        "aarch64" => Ok((ARM64_URL.to_string(), Some(ARM64_SHA.to_string()))),
        "x86_64" => Ok((AMD64_URL.to_string(), Some(AMD64_SHA.to_string()))),
        other => bail!("no pinned cloudflared build for `{other}`; set T3_CLOUDFLARED_URL"),
    }
}

async fn download(url: &str, dest: &Path) -> Result<()> {
    let status = if let Some(curl) = which("curl") {
        tokio::process::Command::new(curl)
            .args([
                "-fL",
                "--retry",
                "3",
                "--connect-timeout",
                "30",
                "-sS",
                "-o",
            ])
            .arg(dest)
            .arg(url)
            .stdin(Stdio::null())
            .status()
            .await
            .context("run curl")?
    } else if let Some(wget) = which("wget") {
        tokio::process::Command::new(wget)
            .args(["-q", "-O"])
            .arg(dest)
            .arg(url)
            .stdin(Stdio::null())
            .status()
            .await
            .context("run wget")?
    } else {
        bail!("curl or wget is required to install cloudflared");
    };
    if !status.success() {
        bail!("download failed ({status}) from {url}");
    }
    Ok(())
}

async fn hash_file(path: &Path) -> Result<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<String> {
        let mut file = std::fs::File::open(&path)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hex(&hasher.finalize()))
    })
    .await
    .context("hash task")?
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::metadata(path) {
            Ok(m) => m.is_file() && m.permissions().mode() & 0o111 != 0,
            Err(_) => false,
        }
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_targets_cover_release_arches() {
        let (url, sha) = download_target().unwrap();
        assert!(url.starts_with("https://github.com/cloudflare/cloudflared/"));
        assert_eq!(sha.unwrap().len(), 64);
    }

    #[test]
    fn managed_path_is_under_tools() {
        let p = managed_path(Path::new("/tmp/t3"));
        assert_eq!(p, Path::new("/tmp/t3/tools/cloudflared"));
    }
}
