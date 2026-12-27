//! `gitlook self-update`: replace the running program with the latest release.
//!
//! Downloads are left to `curl`, which is part of Windows, macOS and nearly every
//! Linux. That saves shipping a whole TLS stack for something used once a month.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256};

const RELEASES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");

/// Name of the release file for this platform, see `.github/workflows/build.yml`.
fn asset() -> Result<String, String> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os @ ("linux" | "windows") => os,
        os => return Err(format!("there are no releases for {os}")),
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        arch => return Err(format!("there are no releases for {arch}")),
    };
    Ok(format!("gitlook-{os}-{arch}{}", std::env::consts::EXE_SUFFIX))
}

fn curl(args: &[&str]) -> Result<String, String> {
    let out = Command::new("curl")
        // No --retry: with it, the curl of macOS reports success for failed downloads.
        .args(["-fsSL", "--connect-timeout", "20"])
        .args(args)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("can't run curl ({e}), get the new version from {RELEASES}"))?;
    if !out.status.success() {
        return Err("the download failed".into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn parse_version(v: &str) -> Option<[u64; 3]> {
    let mut parts = v.trim().strip_prefix('v').unwrap_or(v.trim()).split('.').map(str::parse);
    let version = [parts.next()?.ok()?, parts.next()?.ok()?, parts.next()?.ok()?];
    parts.next().is_none().then_some(version)
}

/// Look up a file in the output of `sha256sum`.
fn checksum<'a>(sums: &'a str, file: &str) -> Option<&'a str> {
    sums.lines().find_map(|l| {
        let (sum, name) = l.split_once(char::is_whitespace)?;
        (name.trim().trim_start_matches('*') == file).then_some(sum)
    })
}

/// Removes the download again if something goes wrong.
struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn run() -> Result<(), String> {
    // Can point to another place that has the same layout, used by the tests.
    let base = std::env::var("GITLOOK_RELEASES").unwrap_or_else(|_| RELEASES.into());
    let asset = asset()?;
    let current = env!("CARGO_PKG_VERSION");

    // The page of the latest release redirects to its tag. Unlike the API, this has
    // no rate limit.
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let url = curl(&["-I", "-o", null, "-w", "%{url_effective}", &format!("{base}/latest")])?;
    let tag = url.trim().rsplit_once("/tag/").map(|x| x.1).ok_or("there is no release yet")?;
    let latest = parse_version(tag).ok_or(format!("unexpected version: {tag}"))?;
    if Some(latest) <= parse_version(current) {
        println!("gitlook {current} is up to date.");
        return Ok(());
    }

    let exe = std::env::current_exe()
        .and_then(|p| crate::git::canonical(&p))
        .map_err(|e| format!("can't find this program: {e}"))?;
    let dir = exe.parent().ok_or("can't find the directory of this program")?;
    // In the same directory, so that it can simply be renamed in the end.
    let suffix = std::env::consts::EXE_SUFFIX;
    let new = Temporary(dir.join(format!(".gitlook-update-{}{suffix}", std::process::id())));
    std::fs::File::create(&new.0).map_err(|e| format!("can't write to {}: {e}", dir.display()))?;

    println!("Updating gitlook {current} to {tag} ...");
    let sums = curl(&[&format!("{base}/download/{tag}/SHA256SUMS")])?;
    let expected = checksum(&sums, &asset).ok_or(format!("{tag} has no file {asset}"))?;
    let target = new.0.to_str().ok_or("the path of this program is not valid text")?;
    curl(&["-o", target, &format!("{base}/download/{tag}/{asset}")])?;

    let data = std::fs::read(&new.0).map_err(|e| format!("can't read the download: {e}"))?;
    let actual: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
    if !actual.eq_ignore_ascii_case(expected) {
        return Err("the download is damaged (wrong checksum), nothing was changed".into());
    }
    std::fs::metadata(&exe)
        .and_then(|m| std::fs::set_permissions(&new.0, m.permissions()))
        .map_err(|e| format!("can't make the download executable: {e}"))?;
    // Better find out now than after replacing the working one.
    let works = Command::new(&new.0).arg("--version").stdout(Stdio::null()).status();
    if !works.is_ok_and(|s| s.success()) {
        return Err("the new version does not run on this machine, nothing was changed".into());
    }
    replace(&new.0, &exe).map_err(|e| format!("can't replace {}: {e}", exe.display()))?;
    println!("Done. Restart gitlook if it is running.");
    Ok(())
}

fn replaced(exe: &Path) -> PathBuf {
    exe.with_extension("old.exe")
}

fn replace(new: &Path, exe: &Path) -> std::io::Result<()> {
    if !cfg!(windows) {
        return std::fs::rename(new, exe);
    }
    // Windows does not overwrite a running program, but lets us move it away.
    let old = replaced(exe);
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old)?;
    std::fs::rename(new, exe).inspect_err(|_| {
        let _ = std::fs::rename(&old, exe);
    })
}

/// Windows can only delete the previous version once it is no longer running.
pub fn clean_up() {
    if cfg!(windows)
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = std::fs::remove_file(replaced(&exe));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(parse_version("v0.10.0") > parse_version("0.9.12"));
        assert_eq!(parse_version("v1.2.3"), Some([1, 2, 3]));
        for bad in ["", "v1.2", "1.2.3.4", "v1.2.3-rc1", "latest"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn checksums_match_the_whole_name() {
        let sums = "aa  gitlook-linux-amd64\nbb *gitlook-windows-amd64.exe\n";
        assert_eq!(checksum(sums, "gitlook-windows-amd64.exe"), Some("bb"));
        assert_eq!(checksum(sums, "gitlook-windows-amd64"), None);
    }
}
