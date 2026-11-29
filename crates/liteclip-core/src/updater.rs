use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;

use crate::config::{Config, replace_file};
use crate::win32;

pub const GITHUB_REPO: &str = "LabelTranslator/LiteClip";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub parsed: (u32, u32, u32),
    pub download_url: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    UpToDate,
    Updated {
        version: String,
        exe_path: PathBuf,
    },
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Per-user install folder (`%LOCALAPPDATA%\Programs\LiteClip`).
pub fn install_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Programs")
        .join("LiteClip")
}

/// Installed executable path (`%LOCALAPPDATA%\Programs\LiteClip\LiteClip.exe`).
pub fn installed_exe() -> PathBuf {
    let name = if cfg!(windows) { "LiteClip.exe" } else { "LiteClip" };
    install_dir().join(name)
}

/// Start Menu shortcut path (`%APPDATA%\Microsoft\Windows\Start Menu\Programs\LiteClip.lnk`).
pub fn start_menu_link() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("LiteClip.lnk")
}

/// Desktop shortcut path (`%USERPROFILE%\Desktop\LiteClip.lnk`).
pub fn desktop_link() -> Option<PathBuf> {
    dirs::desktop_dir().map(|d| d.join("LiteClip.lnk"))
}

/// True when the currently running binary is the installed copy in `%LOCALAPPDATA%\Programs\LiteClip`.
pub fn is_installed_copy() -> bool {
    let Ok(cur) = std::env::current_exe() else {
        return false;
    };
    let target = installed_exe();
    same_path(&cur, &target)
}

/// True when running straight out of a Cargo `target\` build folder (developer build).
pub fn is_dev_target_build() -> bool {
    let Ok(cur) = std::env::current_exe() else {
        return false;
    };
    cur.components().any(|c| {
        let s = c.as_os_str().to_string_lossy();
        s.eq_ignore_ascii_case("target")
    })
}

fn same_path(a: &Path, b: &Path) -> bool {
    let a = a.canonicalize().unwrap_or_else(|_| a.to_path_buf());
    let b = b.canonicalize().unwrap_or_else(|_| b.to_path_buf());
    if cfg!(windows) {
        a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

/// Parses `"v2.0.1"` or `"2.0.1"` (or `"2.0.1.0"`) into `(major, minor, patch)`.
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    let mut parts = s.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse::<u32>().ok()?,
        None => 0,
    };
    if let Some(extra) = parts.next() {
        extra.parse::<u32>().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn current_semver() -> (u32, u32, u32) {
    parse_semver(APP_VERSION).unwrap_or((2, 0, 0))
}

fn select_newest_release(body: &str) -> Option<ReleaseInfo> {
    let releases: Vec<GhRelease> = serde_json::from_str(body).ok()?;
    let mut best: Option<ReleaseInfo> = None;
    for r in releases {
        if r.draft || r.prerelease {
            continue;
        }
        if !(r.tag_name.starts_with('v') || r.tag_name.starts_with('V')) {
            continue;
        }
        let Some(parsed) = parse_semver(&r.tag_name) else {
            continue;
        };
        let Some(asset) = r
            .assets
            .into_iter()
            .find(|a| a.name.eq_ignore_ascii_case("LiteClip.exe") && !a.browser_download_url.is_empty())
        else {
            continue;
        };
        if best.as_ref().is_none_or(|b| parsed > b.parsed) {
            best = Some(ReleaseInfo {
                version: format!("{}.{}.{}", parsed.0, parsed.1, parsed.2),
                parsed,
                download_url: asset.browser_download_url,
                size: asset.size,
            });
        }
    }
    best
}

/// Queries GitHub for a newer `LiteClip.exe` release than `APP_VERSION`.
/// Falls back to `/releases/latest` HTTP redirect if `api.github.com` is rate-limited.
pub fn check_latest_release() -> Result<Option<ReleaseInfo>> {
    let cur = current_semver();
    let api_client = reqwest::blocking::Client::builder()
        .user_agent(format!("LiteClip/{APP_VERSION}"))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .build()?;

    let api_url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases?per_page=20");
    if let Ok(resp) = api_client
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        && resp.status().is_success()
        && let Ok(body) = resp.text()
        && let Some(best) = select_newest_release(&body)
    {
        return Ok((best.parsed > cur).then_some(best));
    }

    // Rate-limit fallback: inspect /releases/latest Location header directly.
    let no_redir = reqwest::blocking::Client::builder()
        .user_agent(format!("LiteClip/{APP_VERSION}"))
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .build()?;

    let latest_url = format!("https://github.com/{GITHUB_REPO}/releases/latest");
    let resp = no_redir
        .get(&latest_url)
        .send()
        .context("failed to check GitHub releases")?;
    let loc = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let Some(idx) = loc.to_ascii_lowercase().rfind("/tag/v") else {
        return Ok(None);
    };
    let tag = loc[idx + 5..].trim_end_matches('/');
    let Some(parsed) = parse_semver(tag) else {
        return Ok(None);
    };
    if parsed <= cur {
        return Ok(None);
    }
    let ver = format!("{}.{}.{}", parsed.0, parsed.1, parsed.2);
    Ok(Some(ReleaseInfo {
        version: ver.clone(),
        parsed,
        download_url: format!(
            "https://github.com/{GITHUB_REPO}/releases/download/v{ver}/LiteClip.exe"
        ),
        size: 0,
    }))
}

/// Cleans up leftover `LiteClip.old*.exe` files from previous in-place updates.
pub fn cleanup_old_binaries() {
    let dir = install_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("liteclip.old") && name.ends_with(".exe") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Checks GitHub for a newer release, downloads `LiteClip.exe`, validates it, and swaps it in-place.
/// Windows permits renaming a currently running `.exe` and placing the new binary at the original path.
pub fn check_and_apply_update(
    on_progress: Option<&dyn Fn(&str, f32)>,
) -> Result<UpdateOutcome> {
    cleanup_old_binaries();

    let Some(info) = check_latest_release()? else {
        return Ok(UpdateOutcome::UpToDate);
    };

    let dir = install_dir();
    std::fs::create_dir_all(&dir)?;
    let exe = installed_exe();
    let fresh = dir.join("LiteClip.new.exe");
    let _ = std::fs::remove_file(&fresh);

    if let Some(cb) = on_progress {
        cb(&format!("Downloading LiteClip v{}...", info.version), 0.05);
    }

    let dl_client = reqwest::blocking::Client::builder()
        .user_agent(format!("LiteClip/{APP_VERSION}"))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(300))
        .build()?;
    let mut resp = dl_client
        .get(&info.download_url)
        .send()
        .with_context(|| format!("failed downloading update v{}", info.version))?;
    if !resp.status().is_success() {
        return Err(anyhow!("update download returned HTTP {}", resp.status()));
    }

    let total = resp.content_length().unwrap_or(info.size).max(1);
    let mut f = std::fs::File::create(&fresh)?;
    let mut buf = [0u8; 64 * 1024];
    let mut got = 0u64;
    let mut magic = [0u8; 2];
    let mut magic_filled = 0usize;

    loop {
        let n = resp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if magic_filled < 2 {
            let take = (2 - magic_filled).min(n);
            magic[magic_filled..magic_filled + take].copy_from_slice(&buf[..take]);
            magic_filled += take;
        }
        f.write_all(&buf[..n])?;
        got = got.saturating_add(n as u64);
        if let Some(cb) = on_progress {
            let frac = (got as f32 / total as f32).clamp(0.0, 1.0);
            cb(&format!("Downloading LiteClip v{}...", info.version), frac * 0.95);
        }
    }
    f.flush()?;
    drop(f);

    // Sanity-check downloaded executable before swapping.
    if (info.size > 0 && got != info.size) || got < 500_000 || (cfg!(windows) && &magic != b"MZ") {
        let _ = std::fs::remove_file(&fresh);
        return Err(anyhow!("downloaded update binary failed integrity check"));
    }

    let mut old = dir.join("LiteClip.old.exe");
    if old.exists() {
        old = dir.join(format!("LiteClip.old-{}.exe", &uuid::Uuid::new_v4().simple().to_string()[..6]));
    }

    if exe.exists()
        && let Err(e) = std::fs::rename(&exe, &old)
    {
        let _ = std::fs::remove_file(&fresh);
        return Err(anyhow!("could not move current LiteClip.exe aside: {e}"));
    }

    let mut swapped = false;
    let mut last_err = None;
    for _ in 0..5 {
        match std::fs::rename(&fresh, &exe) {
            Ok(()) => {
                swapped = true;
                break;
            }
            Err(e) => {
                last_err = Some(e);
                std::thread::sleep(Duration::from_millis(800));
            }
        }
    }
    if !swapped {
        // Restore original binary so the installation is never broken.
        if !exe.exists() && old.exists() {
            let _ = std::fs::rename(&old, &exe);
        }
        let _ = std::fs::remove_file(&fresh);
        return Err(anyhow!(
            "failed to place updated LiteClip.exe: {}",
            last_err.map(|e| e.to_string()).unwrap_or_default()
        ));
    }

    let _ = win32::write_uninstall_entry(&exe, &dir, &info.version);
    if let Some(cb) = on_progress {
        cb(&format!("Updated to LiteClip v{}!", info.version), 1.0);
    }
    Ok(UpdateOutcome::Updated {
        version: info.version,
        exe_path: exe,
    })
}

/// Installs the currently running downloaded `LiteClip.exe` into `%LOCALAPPDATA%\Programs\LiteClip\LiteClip.exe`,
/// stripping Mark-of-the-Web, creating Start Menu / Desktop shortcuts, setting autostart on first install,
/// and relaunching the installed copy.
pub fn install_from_downloaded_copy() -> Result<PathBuf> {
    let cur = std::env::current_exe().context("cannot resolve current_exe")?;
    let dir = install_dir();
    let dest = installed_exe();
    let first_install = !dest.exists();

    win32::stop_other_liteclip_instances();
    std::fs::create_dir_all(&dir)?;

    // Read raw bytes and write fresh file so Windows Mark-of-the-Web (Zone.Identifier ADS) is NOT copied!
    let bytes = std::fs::read(&cur).context("failed reading current LiteClip.exe")?;
    let tmp = dir.join("LiteClip.exe.tmp");
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(&tmp, &bytes).context("failed writing installed LiteClip.exe.tmp")?;
    replace_file(&tmp, &dest).context("failed installing LiteClip.exe")?;

    let _ = win32::create_shortcut(
        &start_menu_link(),
        &dest,
        &dir,
        "LiteClip - Fast Game Clipper, Squads & Voice",
    );
    if first_install
        && let Some(desk) = desktop_link()
    {
        let _ = win32::create_shortcut(
            &desk,
            &dest,
            &dir,
            "LiteClip - Fast Game Clipper, Squads & Voice",
        );
    }
    let _ = win32::write_uninstall_entry(&dest, &dir, APP_VERSION);

    if first_install {
        let mut cfg = Config::load();
        cfg.start_with_windows = true;
        let _ = cfg.save();
        let _ = win32::set_autostart(true, &dest);
    }

    let flag = if first_install { "--first-run" } else { "--updated" };
    Command::new(&dest)
        .arg(flag)
        .spawn()
        .context("failed launching installed LiteClip.exe")?;
    Ok(dest)
}

/// Uninstalls LiteClip shortcuts, autostart, app data, and schedules install folder removal.
/// User clips in `Videos\LiteClip` are NEVER deleted.
pub fn uninstall_self() {
    win32::stop_other_liteclip_instances();
    let _ = win32::set_autostart(false, Path::new(""));
    let _ = std::fs::remove_file(start_menu_link());
    if let Some(desk) = desktop_link() {
        let _ = std::fs::remove_file(desk);
    }
    win32::remove_uninstall_entry();

    for dir in [Config::local_dir(), Config::app_dir()] {
        for _ in 0..5 {
            if !dir.exists() {
                break;
            }
            if std::fs::remove_dir_all(&dir).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let folder = install_dir();
        let cmd = format!(
            "/c for /l %i in (1,1,20) do (ping 127.0.0.1 -n 2 > nul & rmdir /s /q \"{}\" 2> nul & if not exist \"{}\" exit)",
            folder.display(),
            folder.display()
        );
        let _ = Command::new("cmd.exe")
            .raw_arg(&cmd)
            .creation_flags(crate::ffmpeg::CREATE_NO_WINDOW)
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_semver_tags_and_rejects_non_versions() {
        assert_eq!(parse_semver("v2.0.0"), Some((2, 0, 0)));
        assert_eq!(parse_semver("V2.1.4"), Some((2, 1, 4)));
        assert_eq!(parse_semver("1.0.9.0"), Some((1, 0, 9)));
        assert_eq!(parse_semver("ffmpeg-8.1.1"), None);
        assert_eq!(parse_semver("v2.0.0-rc1"), None);
    }

    #[test]
    fn selects_highest_stable_release_with_exe_asset() {
        let sample = r#"[
          {"tag_name":"ffmpeg-8.1.1","draft":false,"prerelease":false,"assets":[{"name":"ffmpeg-8.1.1-win64.zip","browser_download_url":"https://x/ff.zip","size":100}]},
          {"tag_name":"v2.2.0","draft":true,"prerelease":false,"assets":[{"name":"LiteClip.exe","browser_download_url":"https://x/draft.exe","size":1000}]},
          {"tag_name":"v2.1.0","draft":false,"prerelease":true,"assets":[{"name":"LiteClip.exe","browser_download_url":"https://x/pre.exe","size":1000}]},
          {"tag_name":"v2.0.1","draft":false,"prerelease":false,"assets":[{"name":"LiteClip.exe","browser_download_url":"https://x/201.exe","size":16000000}]},
          {"tag_name":"v2.0.0","draft":false,"prerelease":false,"assets":[{"name":"LiteClip.exe","browser_download_url":"https://x/200.exe","size":15900000}]}
        ]"#;
        let best = select_newest_release(sample).expect("release");
        assert_eq!(best.version, "2.0.1");
        assert_eq!(best.parsed, (2, 0, 1));
        assert_eq!(best.download_url, "https://x/201.exe");
        assert_eq!(best.size, 16_000_000);
    }
}
