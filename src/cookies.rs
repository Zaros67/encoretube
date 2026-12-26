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

/// Seule écriture de cookies.txt : fichier temporaire, sync, renommage, une à la fois
/// dans le processus. false si l'écriture a échoué (l'ancien fichier reste en place).
pub fn write(path: &Path, text: &str) -> bool {
    let _g = LOCK.lock();
    crate::config::write_atomic(path, text)
}

/// Déconnexion : efface cookies.txt. Sous le verrou : une mise à jour partie avant ne trouve
/// plus le fichier ensuite, et ne le recrée donc pas.
pub fn erase(path: &Path) {
    let _g = LOCK.lock();
    let _ = std::fs::remove_file(path);
}

/// Cookies qui identifient la session Google : s'ils diffèrent, c'est une autre connexion
/// (peut-être un autre compte)
const IDENTITY: [&str; 6] = ["SID", "__Secure-1PSID", "__Secure-3PSID", "SAPISID", "__Secure-1PAPISID", "__Secure-3PAPISID"];

/// Les deux fichiers portent-ils la même session Google ?
pub fn same_session(a: &str, b: &str) -> bool {
    let (a, b) = (values(a), values(b));
    IDENTITY.iter().all(|n| a.get(*n) == b.get(*n))
}

/// Met à jour cookies.txt avec les cookies renouvelés par une réponse de l'API. `seen` :
/// le fichier lu au début de la requête.
pub fn merge(path: &Path, updates: &[Update], seen: &str) {
    if updates.is_empty() {
        return;
    }
    let _g = LOCK.lock();
    let Ok(text) = std::fs::read_to_string(path) else { return };
    if let Some(new) = apply(&text, &still_valid(&text, seen, updates)) {
        crate::config::write_atomic(path, &new);
    }
}

/// Mises à jour d'une réponse encore bonnes pour le fichier actuel. Cookie par cookie : on
/// ne pose que ceux dont la valeur est restée celle du début de la requête (`seen`), pour
/// ne pas écraser un renouvellement plus récent sans perdre les autres. Session remplacée
/// entre-temps (reconnexion, autre compte) : rien, on ne mélange pas deux sessions.
fn still_valid(text: &str, seen: &str, updates: &[Update]) -> Vec<Update> {
    if !same_session(text, seen) {
        return Vec::new();
    }
    let (now, before) = (values(text), values(seen));
    updates.iter().filter(|(n, _, _)| now.get(n) == before.get(n)).cloned().collect()
}

/// Reprend dans cookies.txt les cookies que yt-dlp a renouvelés dans sa copie (`before` :
/// la copie avant l'appel)
pub fn merge_from_copy(path: &Path, copy: &Path, before: &str) {
    let Ok(copy) = std::fs::read_to_string(copy) else { return };
    // Lecture et écriture sous le même verrou : rien ne change cookies.txt entre les deux
    let _g = LOCK.lock();
    let Ok(master) = std::fs::read_to_string(path) else { return };
    if let Some(new) = apply(&master, &renewed(&master, before, &copy)) {
        crate::config::write_atomic(path, &new);
    }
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
    fn fusion_abandonnee() {
        let dir = std::env::temp_dir().join(format!("encoretube-cookies-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("cookies.txt");
        let u = vec![("__Secure-1PSIDTS".to_string(), "ts2".to_string(), None)];
        assert!(write(&p, FILE));
        merge(&p, &u, FILE);
        assert_eq!(values(&std::fs::read_to_string(&p).unwrap())["__Secure-1PSIDTS"], "ts2");
        // Ce cookie renouvelé pendant la requête : la réponse en retard ne l'écrase pas
        let neuf = FILE.replace("ts1", "neuf");
        assert!(write(&p, &neuf));
        merge(&p, &u, FILE);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), neuf);
        // Déconnexion entre-temps : le fichier n'est pas recréé
        erase(&p);
        merge(&p, &u, FILE);
        assert!(!p.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fusion_cookie_par_cookie() {
        let up = |n: &str, v: &str| (n.to_string(), v.to_string(), None);
        let u = vec![up("__Secure-1PSIDTS", "ts2"), up("SIDCC", "cc2")];
        // Un autre cookie a bougé (yt-dlp, autre réponse) : le renouvellement passe quand même
        let autre = format!("{FILE}.youtube.com\tTRUE\t/\tTRUE\t1900000000\tYSC\tx\n");
        assert_eq!(still_valid(&autre, FILE, &u), u);
        // Renouvelé entre-temps : celui-là seulement est laissé
        assert_eq!(still_valid(&FILE.replace("ts1", "neuf"), FILE, &u), vec![up("SIDCC", "cc2")]);
        // Absent au début de la requête et ajouté depuis : pas écrasé
        let ajoute = format!("{FILE}.youtube.com\tTRUE\t/\tTRUE\t1900000000\tSIDCC\tcc1\n");
        assert_eq!(still_valid(&ajoute, FILE, &u), vec![up("__Secure-1PSIDTS", "ts2")]);
        // Autre session (autre compte) : rien, même un cookie absent des deux côtés
        let compte = FILE.replace("ancien", "autre-compte");
        assert!(still_valid(&compte, FILE, &u).is_empty());
        assert!(!same_session(&compte, FILE) && same_session(&autre, FILE));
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
