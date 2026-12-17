//! Outils externes : yt-dlp (accès à YouTube) et Deno (moteur JavaScript dont yt-dlp a besoin).
//! L'appli les trouve, les télécharge si besoin dans `tools\` et garde yt-dlp à jour.

use crate::i18n::tr;
use std::path::{Path, PathBuf};
use std::process::Command;

const YTDLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const DENO_URL: &str = "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip";

#[derive(Clone, Debug)]
pub struct Tools {
    pub ytdlp: PathBuf,
    /// Deno local à passer à yt-dlp (None = celui du PATH ou absent)
    pub deno: Option<PathBuf>,
}

pub fn tools_dir() -> PathBuf {
    crate::config::base_dir().join("tools")
}

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

/// Cherche un exécutable dans le PATH
fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(exe(name))).find(|p| p.is_file())
}

pub fn hide_console(c: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = c;
}

fn find_ytdlp(custom: &str) -> Option<PathBuf> {
    if !custom.trim().is_empty() {
        let p = PathBuf::from(custom.trim());
        return p.is_file().then_some(p);
    }
    let base = crate::config::base_dir();
    [base.join(exe("yt-dlp")), tools_dir().join(exe("yt-dlp"))]
        .into_iter()
        .find(|p| p.is_file())
        .or_else(|| which("yt-dlp"))
}

fn find_deno() -> Option<PathBuf> {
    let local = tools_dir().join(exe("deno"));
    if local.is_file() {
        return Some(local);
    }
    if which("deno").is_some() {
        return None; // yt-dlp le trouvera seul
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let p = PathBuf::from(home).join(".deno").join("bin").join(exe("deno"));
    p.is_file().then_some(p)
}

fn deno_available() -> bool {
    tools_dir().join(exe("deno")).is_file() || which("deno").is_some() || find_deno().is_some()
}

/// Trouve les outils, et les télécharge s'ils manquent (Windows). Bloquant : à lancer dans un thread.
pub fn ensure(custom_ytdlp: &str, status: &dyn Fn(&str)) -> Result<Tools, String> {
    let ytdlp = match find_ytdlp(custom_ytdlp) {
        Some(p) => p,
        None if cfg!(windows) => {
            status(tr("Téléchargement de yt-dlp…"));
            let dest = tools_dir().join(exe("yt-dlp"));
            download_to(YTDLP_URL, &dest).map_err(|e| format!("Téléchargement de yt-dlp impossible : {e}"))?;
            dest
        }
        None => return Err("yt-dlp introuvable : installe-le ou indique son chemin dans config.json".into()),
    };
    if !deno_available() && cfg!(windows) {
        status(tr("Téléchargement de Deno (moteur JavaScript pour yt-dlp)…"));
        if let Err(e) = download_deno() {
            crate::config::log(&format!("Deno : {e}"));
            status(tr("Deno n'a pas pu être téléchargé : certains titres risquent d'échouer."));
        }
    }
    Ok(Tools { ytdlp, deno: find_deno() })
}

/// `yt-dlp -U` : seulement pour une copie gérée par l'appli (pas celle de winget)
pub fn update_ytdlp(t: &Tools) -> Result<String, String> {
    let ours = t.ytdlp.starts_with(crate::config::base_dir());
    if !ours {
        return Err("yt-dlp n'est pas géré par l'appli (installé ailleurs) : mets-le à jour avec winget".into());
    }
    let mut c = Command::new(&t.ytdlp);
    hide_console(&mut c);
    let out = c.arg("-U").output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
    if out.status.success() { Ok(last) } else { Err(last) }
}

pub fn ytdlp_version(t: &Tools) -> Option<String> {
    let mut c = Command::new(&t.ytdlp);
    hide_console(&mut c);
    let out = c.arg("--version").output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn download_to(url: &str, dest: &Path) -> Result<(), String> {
    let bytes = fetch(url)?;
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = dest.with_extension("part");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dest).map_err(|e| e.to_string())
}

fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let mut resp = ureq::get(url).call().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    std::io::copy(&mut resp.body_mut().with_config().limit(300 * 1024 * 1024).reader(), &mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn download_deno() -> Result<(), String> {
    let bytes = fetch(DENO_URL)?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut file = zip.by_name("deno.exe").map_err(|e| e.to_string())?;
    let dest = tools_dir().join("deno.exe");
    std::fs::create_dir_all(tools_dir()).map_err(|e| e.to_string())?;
    let tmp = dest.with_extension("part");
    let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    std::io::copy(&mut file, &mut out).map_err(|e| e.to_string())?;
    drop(out);
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())
}
