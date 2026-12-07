use crate::runtime::download;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
};

const REPO: &str = "/repos/Kelw1n/zapret-ui/releases/latest";

#[derive(Clone)]
pub struct Release {
    pub version: String,
    url: String,
    digest: String,
}

#[derive(Deserialize)]
struct Metadata {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
    body: Option<String>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

fn version(text: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<_> = text.trim_start_matches('v').split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    Some((
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    ))
}

pub fn latest() -> Result<Option<Release>, String> {
    let metadata: Metadata = serde_json::from_slice(&download("api.github.com", REPO, 512 * 1024)?)
        .map_err(|error| error.to_string())?;
    if metadata.draft || metadata.prerelease {
        return Err("GitHub вернул тестовый релиз.".into());
    }
    let next = version(&metadata.tag_name).ok_or("Некорректная версия интерфейса.")?;
    if next <= version(env!("CARGO_PKG_VERSION")).unwrap() {
        return Ok(None);
    }
    let expected = format!(
        "https://github.com/Kelw1n/zapret-ui/releases/download/{}/ZapretUI.exe",
        metadata.tag_name
    );
    let release = if let Some(asset) = metadata
        .assets
        .iter()
        .find(|asset| asset.name == "ZapretUI.exe" && asset.browser_download_url == expected)
    {
        let digest = asset
            .digest
            .as_deref()
            .and_then(|value| value.strip_prefix("sha256:"))
            .ok_or("Для ZapretUI.exe в релизе отсутствует SHA-256.")?;
        Release {
            version: metadata.tag_name,
            url: expected,
            digest: digest.into(),
        }
    } else {
        // Older releases store their binaries in a pinned commit in this repository.
        let body = metadata.body.unwrap_or_default();
        let url = body
            .split(|ch: char| ch.is_whitespace() || ch == '(' || ch == ')')
            .find(|url| {
                url.starts_with("https://raw.githubusercontent.com/Kelw1n/zapret-ui/")
                    && url.ends_with("/ZapretUI.exe")
            })
            .ok_or("В релизе отсутствует ZapretUI.exe.")?;
        let root = url.strip_suffix("ZapretUI.exe").unwrap();
        let bytes = fetch(&format!("{root}SHA256SUMS.txt"), 8192)?;
        let text = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
        let digest = text
            .lines()
            .find_map(|line| {
                let mut columns = line.split_whitespace();
                let hash = columns.next()?;
                (columns.next()? == "ZapretUI.exe").then_some(hash)
            })
            .ok_or("Не найдена контрольная сумма интерфейса.")?;
        Release {
            version: metadata.tag_name,
            url: url.into(),
            digest: digest.into(),
        }
    };
    if release.digest.len() != 64 || !release.digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Некорректная контрольная сумма интерфейса.".into());
    }
    Ok(Some(release))
}

fn fetch(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    for host in ["github.com", "raw.githubusercontent.com"] {
        if let Some(path) = url.strip_prefix(&format!("https://{host}")) {
            if path.starts_with("/Kelw1n/zapret-ui/") {
                return download(host, path, limit);
            }
        }
    }
    Err("Неизвестный источник обновления интерфейса.".into())
}

pub fn prepare(release: &Release) -> Result<PathBuf, String> {
    let bytes = fetch(&release.url, 64 * 1024 * 1024)?;
    if !bytes.starts_with(b"MZ")
        || !format!("{:x}", Sha256::digest(&bytes)).eq_ignore_ascii_case(&release.digest)
    {
        return Err("Контрольная сумма обновления интерфейса не совпала.".into());
    }
    let folder = crate::startup::runtime_root().map_err(|error| error.to_string())?;
    let path = folder.join("ZapretUI-update.exe");
    fs::write(&path, bytes).map_err(|error| error.to_string())?;
    Ok(path)
}

pub fn install(downloaded: &std::path::Path) -> Result<(), String> {
    let current = std::env::current_exe().map_err(|error| error.to_string())?;
    let quote = |path: &std::path::Path| path.to_string_lossy().replace('\'', "''");
    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$target = '{target}'
$source = '{source}'
$backup = $target + '.previous'
try {{
  $p = [System.Diagnostics.Process]::GetProcessById({pid})
  $p.WaitForExit()
}} catch {{}}
try {{
  Move-Item -LiteralPath $target -Destination $backup -Force
  Move-Item -LiteralPath $source -Destination $target -Force
  Start-Process -FilePath $target -ArgumentList '--updated'
}} catch {{
  if (Test-Path -LiteralPath $backup) {{
    Move-Item -LiteralPath $backup -Destination $target -Force
    Start-Process -FilePath $target
  }}
  $_ | Out-String | Set-Content -LiteralPath ($target + '.update-error.txt')
}}
"#,
        target = quote(&current),
        source = quote(downloaded),
        pid = std::process::id()
    );
    let folder = crate::startup::runtime_root().map_err(|error| error.to_string())?;
    let script_path = folder.join("install-interface.ps1");
    fs::write(&script_path, script).map_err(|error| error.to_string())?;
    // Use the system interpreter with detached lifetime so it can replace this exe.
    let mut system = [0u16; 32768];
    let length = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(
            system.as_mut_ptr(),
            system.len() as u32,
        )
    } as usize;
    if length == 0 || length >= system.len() {
        return Err("Не найден системный PowerShell.".into());
    }
    use std::os::windows::ffi::OsStringExt;
    let powershell = PathBuf::from(std::ffi::OsString::from_wide(&system[..length]))
        .join("WindowsPowerShell/v1.0/powershell.exe");
    Command::new(powershell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(script_path)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_are_compared_numerically() {
        assert!(version("v0.10.0") > version("v0.8.9"));
        assert_eq!(version("0.8.0"), version("v0.8.0"));
        assert!(version("v0.8.0-beta").is_none());
        assert!(version("1.2.3.4").is_none());
    }
}
