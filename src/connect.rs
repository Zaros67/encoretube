//! Réception de la session envoyée par l'extension « EncoreTube Connect » (Chrome, Edge…).
//! Écoute uniquement sur 127.0.0.1 et n'accepte que les requêtes venant d'une extension.

use serde::Deserialize;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PORT: u16 = 47392;

#[derive(Deserialize)]
struct Cookie {
    domain: String,
    path: String,
    secure: bool,
    #[serde(rename = "httpOnly")]
    http_only: bool,
    expires: i64,
    name: String,
    value: String,
}

#[derive(Deserialize)]
struct Payload {
    cookies: Vec<Cookie>,
}

/// Fichiers de l'extension, copiés à côté de l'appli pour « Charger l'extension non empaquetée »
const FILES: &[(&str, &[u8])] = &[
    ("manifest.json", include_bytes!("../extension/manifest.json")),
    ("background.js", include_bytes!("../extension/background.js")),
    ("popup.html", include_bytes!("../extension/popup.html")),
    ("popup.js", include_bytes!("../extension/popup.js")),
    ("icon16.png", include_bytes!("../extension/icon16.png")),
    ("icon32.png", include_bytes!("../extension/icon32.png")),
    ("icon48.png", include_bytes!("../extension/icon48.png")),
    ("icon128.png", include_bytes!("../extension/icon128.png")),
];

pub fn extension_dir() -> std::path::PathBuf {
    crate::config::base_dir().join("extension-chrome")
}

/// Écrit (ou remet à jour) le dossier de l'extension
pub fn install_extension_files() {
    let dir = extension_dir();
    let _ = std::fs::create_dir_all(&dir);
    for (name, bytes) in FILES {
        let p = dir.join(name);
        if std::fs::read(&p).map(|b| b != *bytes).unwrap_or(true) {
            let _ = std::fs::write(&p, bytes);
        }
    }
}

/// Lance l'écoute ; `on_received(nouveau)` est appelé après chaque écriture de cookies.txt
pub fn listen(on_received: impl Fn(bool) + Send + 'static) {
    let Ok(l) = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], PORT))) else {
        crate::config::log("Extension : port 47392 déjà utilisé, réception désactivée");
        return;
    };
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            match handle(s) {
                Ok(Some(new)) => on_received(new),
                Ok(None) => {}
                Err(e) => crate::config::log(&format!("Connexion échouée (extension) : {e}")),
            }
        }
    });
}

fn respond(s: &mut TcpStream, status: &str, origin: &str) {
    let _ = write!(
        s,
        "HTTP/1.1 {status}\r\nAccess-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Methods: POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
}

fn handle(mut s: TcpStream) -> Result<Option<bool>, String> {
    s.set_read_timeout(Some(Duration::from_secs(3))).ok();
    let mut r = BufReader::new(s.try_clone().map_err(|e| e.to_string())?);
    let mut first = String::new();
    r.read_line(&mut first).map_err(|e| e.to_string())?;
    let (mut len, mut origin) = (0usize, String::new());
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).map_err(|e| e.to_string())? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => len = v.trim().parse().unwrap_or(0),
                "origin" => origin = v.trim().to_string(),
                _ => {}
            }
        }
    }
    // Seule une extension de navigateur peut parler à l'appli (pas une page web)
    if !(origin.starts_with("chrome-extension://") || origin.starts_with("moz-extension://") || origin.starts_with("extension://")) {
        respond(&mut s, "403 Forbidden", "null");
        return Ok(None);
    }
    if first.starts_with("OPTIONS") {
        respond(&mut s, "204 No Content", &origin);
        return Ok(None);
    }
    if !first.starts_with("POST /cookies") || len == 0 || len > 512 * 1024 {
        respond(&mut s, "400 Bad Request", &origin);
        return Ok(None);
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).map_err(|e| e.to_string())?;
    let p: Payload = serde_json::from_slice(&body).map_err(|_| "données illisibles".to_string())?; // sans le détail : il peut citer une valeur
    let new = write(&p.cookies)?;
    respond(&mut s, "200 OK", &origin);
    Ok(Some(new))
}

/// Écrit cookies.txt ; renvoie true si l'appli n'avait pas encore de compte
fn write(cookies: &[Cookie]) -> Result<bool, String> {
    let yt: Vec<&Cookie> = cookies.iter().filter(|c| c.domain.ends_with("youtube.com")).collect();
    let names: Vec<&str> = yt.iter().map(|c| c.name.as_str()).collect();
    if !crate::ytdlp::names_complete(&names) {
        return Err("session reçue incomplète (cookies principaux absents)".into());
    }
    let path = crate::config::base_dir().join("cookies.txt");
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let new = !path.exists();
    let far = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + 365 * 86_400;
    const HEADER: &str = "# Netscape HTTP Cookie File\n# Écrit par EncoreTube (extension EncoreTube Connect)\n\n";
    let mut out = String::from(HEADER);
    for c in yt {
        let domain = if c.domain.starts_with('.') { c.domain.clone() } else { format!(".{}", c.domain) };
        let prefix = if c.http_only { "#HttpOnly_" } else { "" };
        let exp = if c.expires > 0 { c.expires } else { far };
        out.push_str(&format!(
            "{prefix}{domain}\tTRUE\t{}\t{}\t{exp}\t{}\t{}\n",
            c.path,
            if c.secure { "TRUE" } else { "FALSE" },
            c.name,
            c.value
        ));
    }
    std::fs::write(&path, out).map_err(|e| e.to_string())?;
    // L'extension renvoie la session à chaque renouvellement : une ligne seulement à la première
    if !old.starts_with(HEADER) {
        crate::config::log("Connexion réussie (extension)");
    }
    Ok(new)
}
