//! cookies.txt (format Netscape) : suivi des cookies renouvelés par YouTube.
//!
//! Google renouvelle régulièrement certains cookies de session (`__Secure-1PSIDTS`,
//! `SIDCC`…) dans ses réponses. Un navigateur les enregistre au fur et à mesure ; si on
//! continue d'envoyer les anciens, Google finit par couper la session. On fait donc
//! pareil : chaque cookie renouvelé (réponse de l'API, copie rendue par yt-dlp) met à jour
//! cookies.txt. On ne supprime jamais un cookie : une suppression envoyée par erreur ne
//! peut pas déconnecter l'appli.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static LOCK: Mutex<()> = Mutex::new(());

/// Cookie renouvelé : nom, valeur, date d'expiration (secondes Unix) si connue
pub type Update = (String, String, Option<i64>);

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Champs d'une ligne de cookie YouTube (domaine, …, nom, valeur), sinon None
fn fields(line: &str) -> Option<(bool, Vec<String>)> {
    let (http_only, l) = match line.strip_prefix("#HttpOnly_") {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    if l.starts_with('#') {
        return None;
    }
    let f: Vec<String> = l.split('\t').map(|s| s.trim_end_matches(['\r', '\n']).to_string()).collect();
    (f.len() >= 7 && f[0].ends_with("youtube.com")).then_some((http_only, f))
}

/// Cookies YouTube d'un fichier : nom → valeur
pub fn values(text: &str) -> HashMap<String, String> {
    text.lines().filter_map(fields).map(|(_, f)| (f[5].clone(), f[6].clone())).collect()
}

/// Applique les cookies renouvelés au texte de cookies.txt. Renvoie None si rien ne change.
pub fn apply(text: &str, updates: &[Update]) -> Option<String> {
    let mut pending: Vec<&Update> = updates.iter().filter(|(n, v, _)| !n.is_empty() && !v.is_empty()).collect();
    let mut changed = false;
    let mut out = String::with_capacity(text.len() + 256);
    for line in text.lines() {
        if let Some((http_only, mut f)) = fields(line) {
            if let Some(i) = pending.iter().position(|(n, _, _)| *n == f[5]) {
                let (_, v, exp) = pending.remove(i);
                if f[6] != *v {
                    f[6] = v.clone();
                    changed = true;
                }
                if let Some(e) = exp {
                    f[4] = e.to_string();
                }
                out.push_str(if http_only { "#HttpOnly_" } else { "" });
                out.push_str(&f.join("\t"));
                out.push('\n');
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    // Nouveaux cookies (ex. : un jeton de session apparu avec le renouvellement)
    for (n, v, exp) in pending {
        let e = exp.unwrap_or_else(|| now() + 365 * 86_400);
        out.push_str(&format!(".youtube.com\tTRUE\t/\tTRUE\t{e}\t{n}\t{v}\n"));
        changed = true;
    }
    changed.then_some(out)
}

/// Met à jour cookies.txt avec les cookies renouvelés (écriture atomique)
pub fn merge(path: &Path, updates: &[Update]) {
    if updates.is_empty() {
        return;
    }
    let _g = LOCK.lock();
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let Some(new) = apply(&text, updates) else { return };
    let tmp = path.with_extension("txt.tmp");
    if std::fs::write(&tmp, new).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Reprend dans cookies.txt les cookies que yt-dlp a renouvelés dans sa copie (`before` :
/// la copie avant l'appel)
pub fn merge_from_copy(path: &Path, copy: &Path, before: &str) {
    let (Ok(master), Ok(copy)) = (std::fs::read_to_string(path), std::fs::read_to_string(copy)) else { return };
    merge(path, &renewed(&master, before, &copy));
}

/// Cookies changés par yt-dlp, sauf ceux que cookies.txt a renouvelés entre-temps : la
/// copie, plus ancienne, écraserait une session toute neuve
fn renewed(master: &str, before: &str, copy: &str) -> Vec<Update> {
    let (master, before) = (values(master), values(before));
    values(copy)
        .into_iter()
        .filter(|(n, v)| before.get(n) != Some(v) && master.get(n) == before.get(n))
        .map(|(n, v)| (n, v, None))
        .collect()
}

/// En-tête Set-Cookie → cookie renouvelé. Les suppressions sont ignorées, comme les
/// cookies d'autres domaines.
pub fn parse_set_cookie(header: &str) -> Option<Update> {
    let mut parts = header.split(';');
    let (name, value) = parts.next()?.trim().split_once('=')?;
    let mut exp = None;
    for attr in parts {
        let (k, v) = attr.trim().split_once('=').unwrap_or((attr.trim(), ""));
        match k.to_ascii_lowercase().as_str() {
            "domain" if !v.trim_start_matches('.').ends_with("youtube.com") => return None,
            "max-age" => {
                let secs: i64 = v.parse().ok()?;
                if secs <= 0 {
                    return None; // suppression
                }
                exp = Some(now() + secs);
            }
            "expires" if v.contains("1970") || v.contains("1990") => return None, // suppression
            _ => {}
        }
    }
    let value = value.trim().trim_matches('"');
    if value.is_empty() || value == "EXPIRED" || value == "deleted" {
        return None;
    }
    Some((name.trim().to_string(), value.to_string(), exp))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "# Netscape HTTP Cookie File\n\
.youtube.com\tTRUE\t/\tTRUE\t1900000000\tSID\tancien\n\
#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1900000000\t__Secure-1PSIDTS\tts1\n";

    #[test]
    fn renouvellement() {
        let u = vec![("__Secure-1PSIDTS".to_string(), "ts2".to_string(), None), ("SIDCC".to_string(), "cc".to_string(), Some(1950000000))];
        let out = apply(FILE, &u).unwrap();
        let v = values(&out);
        assert_eq!(v["__Secure-1PSIDTS"], "ts2");
        assert_eq!(v["SID"], "ancien");
        assert_eq!(v["SIDCC"], "cc");
        assert!(out.contains("#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1900000000\t__Secure-1PSIDTS\tts2"));
        // Rien de neuf : pas de réécriture
        assert!(apply(&out, &u[..1]).is_none());
    }

    #[test]
    fn copie_yt_dlp_perimee() {
        let copy = FILE.replace("ts1", "ts2");
        assert_eq!(renewed(FILE, FILE, &copy), vec![("__Secure-1PSIDTS".to_string(), "ts2".to_string(), None)]);
        // Session renouvelée pendant l'appel : ni l'ancienne copie ni son renouvellement ne l'écrasent
        let master = FILE.replace("ts1", "neuf");
        assert!(renewed(&master, FILE, FILE).is_empty());
        assert!(renewed(&master, FILE, &copy).is_empty());
    }

    #[test]
    fn en_tetes() {
        let u = parse_set_cookie("__Secure-1PSIDTS=sidts-abc; Domain=.youtube.com; Path=/; Max-Age=63072000; Secure; HttpOnly").unwrap();
        assert_eq!((u.0.as_str(), u.1.as_str()), ("__Secure-1PSIDTS", "sidts-abc"));
        assert!(u.2.is_some());
        assert!(parse_set_cookie("SID=EXPIRED; Domain=.youtube.com; Expires=Thu, 01-Jan-1970 00:00:01 GMT").is_none());
        assert!(parse_set_cookie("NID=x; Domain=.google.com").is_none());
        assert!(parse_set_cookie("YSC=y; Max-Age=0").is_none());
    }
}
