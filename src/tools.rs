//! Outils externes : yt-dlp (accès à YouTube) et Deno (moteur JavaScript dont yt-dlp a besoin).
//! L'appli les trouve, les télécharge si besoin dans `tools\` et garde yt-dlp à jour.

use crate::i18n::tr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const YTDLP_SUMS_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS";
const DENO_SUM_URL: &str = "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip.sha256sum";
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

/// Agent ureq partagé : connexions réutilisées, et toujours un délai (ureq n'en a aucun par défaut)
fn agent(connect: u64, response: u64, total: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(connect)))
        .timeout_recv_response(Some(Duration::from_secs(response)))
        .timeout_global(Some(Duration::from_secs(total)))
        .build()
        .into()
}

/// API (YouTube Music, GitHub) : 20 s en tout
pub fn http_api() -> &'static ureq::Agent {
    static A: LazyLock<ureq::Agent> = LazyLock::new(|| agent(10, 20, 20));
    &A
}

/// Vignettes : 10 s en tout
pub fn http_images() -> &'static ureq::Agent {
    static A: LazyLock<ureq::Agent> = LazyLock::new(|| agent(10, 10, 10));
    &A
}

/// Gros téléchargements (yt-dlp, Deno, mise à jour) : délais courts pour joindre le serveur
/// et recevoir sa réponse, puis plafond large de 30 min pour le corps. ureq n'a pas de délai
/// d'inactivité (`timeout_recv_body` est une durée totale) : une connexion lente n'est pas
/// coupée, mais un corps figé attend le plafond.
pub fn http_download() -> &'static ureq::Agent {
    static A: LazyLock<ureq::Agent> = LazyLock::new(|| agent(20, 30, 1800));
    &A
}

/// Rattache un yt-dlp à l'appli : Windows le tue (avec ses propres processus) dès que l'appli
/// se termine, même plantée. Jamais pour la fenêtre de connexion ni pour une mise à jour.
#[cfg(windows)]
fn tie_to_app(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::*;
    // Poignée jamais fermée par l'appli : c'est sa fermeture par Windows, à la fin, qui tue le groupe
    static JOB: LazyLock<isize> = LazyLock::new(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return 0;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const _, std::mem::size_of_val(&info) as u32);
        if ok == 0 { 0 } else { job as isize }
    });
    // shortcut: rattaché juste après le lancement (pas de démarrage suspendu) ; un sous-processus
    // créé dans ce court instant y échapperait, à revoir si des restes de yt-dlp sont constatés
    if *JOB == 0 || unsafe { AssignProcessToJobObject(*JOB as _, child.as_raw_handle() as _) } == 0 {
        crate::config::log("yt-dlp : rattachement à l'appli impossible (il pourrait lui survivre)");
    }
}

/// Lance yt-dlp et attend sa fin, `limit` au plus : passé ce délai il est arrêté (erreur
/// `TimedOut`). Les deux sorties sont lues en même temps, pour qu'aucune ne le bloque.
pub fn run_limited(mut c: Command, limit: Duration) -> std::io::Result<std::process::Output> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    #[cfg(windows)]
    tie_to_app(&child);
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [child.stdout.take().map(|p| Box::new(p) as _), child.stderr.take().map(|p| Box::new(p) as _)];
    let (tx, rx) = std::sync::mpsc::channel();
    for (i, pipe) in pipes.into_iter().enumerate() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            let _ = tx.send((i, buf));
        });
    }
    let end = Instant::now() + limit;
    // Délai dépassé : on n'attend pas les fils de lecture (ils finissent quand les sorties se ferment)
    let stop = |child: &mut std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
        std::io::Error::new(std::io::ErrorKind::TimedOut, format!("aucune fin après {} s, arrêté", limit.as_secs()))
    };
    let mut bufs = [Vec::new(), Vec::new()];
    for _ in 0..2 {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok((i, b)) => bufs[i] = b,
            Err(_) => return Err(stop(&mut child)),
        }
    }
    // Sorties fermées : le processus se termine aussitôt, sauf blocage
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if Instant::now() >= end {
            return Err(stop(&mut child));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let [stdout, stderr] = bufs;
    Ok(std::process::Output { status, stdout, stderr })
}

/// Le processus `pid` existe-t-il encore ? (dans le doute : oui)
pub fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return std::io::Error::last_os_error().raw_os_error() == Some(5); // accès refusé : il existe
        }
        CloseHandle(h);
    }
    let _ = pid;
    true
}

/// Empreinte SHA-256 en hexadécimal (API de Windows, sans dépendance) ; None si indisponible
pub fn sha256_hex(data: &[u8]) -> Option<String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
        let mut out = [0u8; 32];
        let len = u32::try_from(data.len()).ok()?;
        let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, data.as_ptr(), len, out.as_mut_ptr(), 32) };
        (status >= 0).then(|| out.iter().map(|b| format!("{b:02x}")).collect())
    }
    #[cfg(not(windows))]
    {
        let _ = data;
        None
    }
}

/// Empreinte SHA-256 (64 chiffres hexadécimaux) lue dans un fichier d'empreintes. `file` :
/// ne regarder que la ligne de ce fichier (liste « empreinte  nom ») ; None : la première trouvée.
pub fn find_digest(text: &str, file: Option<&str>) -> Option<String> {
    text.lines()
        .filter(|l| file.is_none_or(|f| l.split_whitespace().any(|w| w.trim_start_matches('*') == f)))
        .flat_map(|l| l.split_whitespace())
        .find(|w| w.len() == 64 && w.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|w| w.to_ascii_lowercase())
}

/// Compare `bytes` à l'empreinte officielle. Différente : Err, rien n'est installé (l'ancien
/// fichier reste). Absente ou incalculable : on continue comme avant, et c'est noté.
pub fn verify(what: &str, bytes: &[u8], official: Option<String>) -> Result<(), String> {
    match (official, sha256_hex(bytes)) {
        (Some(o), Some(h)) if o == h => Ok(()),
        (Some(_), Some(_)) => {
            let e = format!("{what} : empreinte SHA-256 différente de l'officielle, téléchargement refusé");
            crate::config::log(&e);
            Err(e)
        }
        _ => {
            crate::config::log(&format!("{what} : empreinte SHA-256 officielle absente, téléchargement non vérifié"));
            Ok(())
        }
    }
}

/// Écrit un fichier et attend qu'il soit vraiment sur le disque (avant un renommage)
pub fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::File::create(path)?;
    f.write_all(bytes)?;
    f.sync_all()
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
            download_to(YTDLP_URL, &dest, YTDLP_SUMS_URL, Some("yt-dlp.exe")).map_err(|e| format!("Téléchargement de yt-dlp impossible : {e}"))?;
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
    c.arg("-U");
    let out = run_limited(c, Duration::from_secs(600)).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
    if out.status.success() { Ok(last) } else { Err(last) }
}

pub fn ytdlp_version(t: &Tools) -> Option<String> {
    let mut c = Command::new(&t.ytdlp);
    hide_console(&mut c);
    c.arg("--version");
    let out = run_limited(c, Duration::from_secs(60)).ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Empreinte officielle publiée à `url` (None si elle n'a pas pu être lue)
fn official_digest(url: &str, file: Option<&str>) -> Option<String> {
    let mut bytes = fetch(url).ok()?;
    bytes.retain(|b| *b != 0); // fichier écrit par PowerShell : parfois en UTF-16
    find_digest(&String::from_utf8_lossy(&bytes), file)
}

fn download_to(url: &str, dest: &Path, sums_url: &str, name: Option<&str>) -> Result<(), String> {
    let bytes = fetch(url)?;
    verify(&dest.file_name().unwrap_or_default().to_string_lossy(), &bytes, official_digest(sums_url, name))?;
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = dest.with_extension("part");
    write_synced(&tmp, &bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dest).map_err(|e| e.to_string())
}

fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let mut resp = http_download().get(url).call().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    std::io::copy(&mut resp.body_mut().with_config().limit(300 * 1024 * 1024).reader(), &mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn download_deno() -> Result<(), String> {
    let bytes = fetch(DENO_URL)?;
    verify("deno.zip", &bytes, official_digest(DENO_SUM_URL, None))?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut file = zip.by_name("deno.exe").map_err(|e| e.to_string())?;
    let dest = tools_dir().join("deno.exe");
    std::fs::create_dir_all(tools_dir()).map_err(|e| e.to_string())?;
    let tmp = dest.with_extension("part");
    let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    std::io::copy(&mut file, &mut out).map_err(|e| e.to_string())?;
    out.sync_all().map_err(|e| e.to_string())?;
    drop(out);
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empreintes() {
        let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let other = "0".repeat(64);
        // Liste de yt-dlp : la ligne du bon fichier, pas la première
        let sums = format!("{other}  yt-dlp\n{}  yt-dlp.exe\n{other}  yt-dlp.exe.sig\n", h.to_uppercase());
        assert_eq!(find_digest(&sums, Some("yt-dlp.exe")).as_deref(), Some(h));
        assert_eq!(find_digest(&sums, Some("absent.exe")), None);
        // Fichier de Deno : forme PowerShell ou simple
        assert_eq!(find_digest(&format!("Algorithm : SHA256\r\nHash      : {h}\r\nPath      : x.zip\r\n"), None).as_deref(), Some(h));
        assert_eq!(find_digest(&format!("{h}  deno.zip\n"), None).as_deref(), Some(h));
        assert_eq!(find_digest("<html>404</html>", None), None);
        #[cfg(windows)]
        {
            assert_eq!(sha256_hex(b"abc").as_deref(), Some(h));
            assert!(verify("test", b"abc", Some(h.into())).is_ok());
        }
    }

    #[cfg(windows)]
    #[test]
    fn processus_borne() {
        // Trop long : arrêté à l'échéance, sans attendre sa fin
        let mut c = Command::new("cmd");
        c.args(["/c", "ping -n 30 127.0.0.1 >nul"]);
        let start = Instant::now();
        let e = run_limited(c, Duration::from_millis(300)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(10));
        // Normal : les deux sorties reviennent
        let mut c = Command::new("cmd");
        c.args(["/c", "echo oui& echo non 1>&2"]);
        let out = run_limited(c, Duration::from_secs(20)).unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "oui");
        assert_eq!(String::from_utf8_lossy(&out.stderr).trim(), "non");
        assert!(pid_alive(std::process::id()));
    }
}
