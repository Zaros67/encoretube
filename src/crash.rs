//! Rapports de plantage : écrits sur disque au moment du plantage, puis proposés à l'envoi
//! au lancement suivant (jamais envoyés pendant le plantage, ni sans l'accord de l'utilisateur).
//! Le rapport est anonymisé : version, système, message d'erreur et fin du journal,
//! sans nom d'utilisateur, chemins personnels ni cookies.

use std::path::PathBuf;

/// Canal ntfy.sh qui reçoit les rapports (s'y abonner dans l'appli ntfy pour être notifié)
pub const NTFY_TOPIC: &str = "ytm-lite-crash-g6gtobg1ze";
/// Taille maximale d'un message ntfy
const MAX_LEN: usize = 3800;

fn path() -> PathBuf {
    crate::config::base_dir().join("crash.txt")
}

/// Retire de la ligne tout ce qui identifie la personne
fn scrub(s: &str) -> String {
    let mut out = s.to_string();
    for var in ["USERPROFILE", "HOME", "LOCALAPPDATA", "APPDATA"] {
        if let Ok(v) = std::env::var(var) {
            if v.len() > 3 {
                out = out.replace(&v, "~");
            }
        }
    }
    for var in ["USERNAME", "USER"] {
        if let Ok(v) = std::env::var(var) {
            if v.len() > 2 {
                out = out.replace(&v, "<user>");
            }
        }
    }
    // Jamais de cookies ni d'en-têtes d'authentification dans un rapport
    out.lines()
        .filter(|l| {
            let l = l.to_ascii_lowercase();
            !(l.contains("sapisid") || l.contains("cookie") || l.contains("authorization"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn log_tail(n: usize) -> String {
    let text = std::fs::read_to_string(crate::config::base_dir().join("encoretube.log")).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Appelé par le gestionnaire de panique : écrit le rapport pour le prochain lancement
pub fn record(info: &std::panic::PanicHookInfo) {
    let msg = info
        .payload()
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(sans message)".into());
    let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
    let thread = std::thread::current().name().unwrap_or("?").to_string();
    record_text(&format!("Panique dans « {thread} » : {msg}\nÀ : {at}"));
}

/// Erreur fatale hors panique (fenêtre impossible à créer, etc.)
pub fn record_text(what: &str) {
    let report = format!(
        "EncoreTube {} · {} {}\n{}\n\n--- Fin du journal ---\n{}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        what,
        log_tail(25)
    );
    let _ = std::fs::write(path(), scrub(&report));
}

/// Rapport en attente depuis le dernier plantage
pub fn pending() -> Option<String> {
    std::fs::read_to_string(path()).ok().filter(|s| !s.trim().is_empty())
}

pub fn discard() {
    let _ = std::fs::remove_file(path());
}

/// Envoie le rapport (à lancer hors du fil de l'interface)
pub fn send(report: &str) -> Result<(), String> {
    let mut body = report.to_string();
    if body.len() > MAX_LEN {
        let mut cut = MAX_LEN;
        while !body.is_char_boundary(cut) {
            cut -= 1;
        }
        body.truncate(cut);
    }
    ureq::post(&format!("https://ntfy.sh/{NTFY_TOPIC}"))
        .header("Title", &format!("EncoreTube {} : plantage", env!("CARGO_PKG_VERSION")))
        .header("Tags", "boom")
        .header("Priority", "high")
        .send(body.as_bytes())
        .map_err(|e| e.to_string())?;
    discard();
    Ok(())
}
