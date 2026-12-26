//! Tout ce qui parle à YouTube passe par yt-dlp.
//! Quand YouTube change quelque chose : `yt-dlp -U` et c'est reparti.

use crate::i18n::tr;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Préfixe des erreurs « YouTube demande une pause » : le lecteur réessaie au lieu de sauter le titre
pub const PAUSE: &str = "[pause] ";

/// Refus Premium de suite, compte connecté, avant d'arrêter les téléchargements
const PREMIUM_LIMIT: u32 = 2;

/// Titre réservé aux abonnés : pas d'abonnement, ou session périmée (YouTube voit un visiteur)
pub fn is_premium_only(e: &str) -> bool {
    e.contains("Music Premium members")
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration: Option<f64>,
}

impl Track {
    pub fn url(&self) -> String {
        format!("https://music.youtube.com/watch?v={}", self.id)
    }
    pub fn thumbnail(&self) -> String {
        format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", self.id)
    }
}

#[derive(Clone, Debug)]
pub enum Item {
    Track(Track),
    /// Playlist, album ou artiste. `url` : adresse de playlist, ou `ytm:album:<id>` / `ytm:artist:<id>`
    Playlist { title: String, url: String, subtitle: String, thumb: Option<String> },
}

/// Noms des cookies d'un fichier cookies.txt (format Netscape), domaine youtube.com
pub fn cookie_names(text: &str) -> std::collections::HashSet<String> {
    text.lines()
        .map(|l| l.strip_prefix("#HttpOnly_").unwrap_or(l))
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() >= 7 && f[0].ends_with("youtube.com")).then(|| f[5].to_string())
        })
        .collect()
}

/// Session Google complète : il faut les cookies principaux (SID et SAPISID, ou leurs
/// versions « __Secure-1P »). Les seuls cookies « 3P » ne suffisent pas : YouTube
/// répond alors comme à un visiteur déconnecté (playlists privées « inexistantes »).
pub fn names_complete<S: AsRef<str>>(names: &[S]) -> bool {
    let has = |n: &str| names.iter().any(|x| x.as_ref() == n);
    (has("SAPISID") || has("__Secure-1PAPISID")) && (has("SID") || has("__Secure-1PSID"))
}

pub fn session_complete(text: &str) -> bool {
    names_complete(&cookie_names(text).into_iter().collect::<Vec<_>>())
}

/// Échéance d'une liste demandée à yt-dlp : au-delà il est bloqué et on l'arrête
const LIST_LIMIT: Duration = Duration::from_secs(600);
/// Échéance d'un téléchargement : très large, un long mix sur une ligne lente doit aboutir
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(3600);

/// Début du nom des anciens dossiers de cache mis de côté pour être effacés
const CACHE_ASIDE: &str = "cache.a-vider-";

/// Ménage du lancement, hors du fil de l'interface : anciens caches mis de côté, et copies
/// de cookies laissées par un yt-dlp interrompu (effacées sans être lues). Une copie dont
/// le processus tourne encore (autre instance) est laissée.
fn startup_cleanup(base: &Path) {
    let entries = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten();
    for e in entries(base) {
        if e.file_name().to_string_lossy().starts_with(CACHE_ASIDE) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    for e in entries(&base.join("cookies-ytdlp")) {
        if !copy_in_use(&e.file_name().to_string_lossy(), crate::tools::pid_alive) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Copie de cookies « <pid>-<n>.txt » : encore utilisée par un processus en vie ?
fn copy_in_use(name: &str, alive: impl Fn(u32) -> bool) -> bool {
    name.split_once('-').and_then(|(pid, _)| pid.parse().ok()).is_some_and(alive)
}

pub struct Ytdlp {
    exe: Mutex<Option<PathBuf>>,
    deno: Mutex<Option<PathBuf>>,
    cookies: PathBuf,
    /// Session complète ? (mémorisé selon la date de cookies.txt, pour ne pas le relire à chaque image)
    session: Mutex<Option<(std::time::SystemTime, bool)>>,
    cache: PathBuf,
    /// Titres gardés pour l'écoute hors ligne
    pub offline: crate::offline::Offline,
    /// Lecteur (lecture) et téléchargement hors ligne (écriture) ne demandent pas en même temps
    pub gate: std::sync::RwLock<()>,
    /// Frein anti-blocage : pas de requête avant cet instant
    cooldown: Mutex<(Option<Instant>, u64)>,
    /// Refus Premium de suite avec compte connecté
    premium_refused: AtomicU32,
}

impl Ytdlp {
    /// Les outils sont fournis plus tard par `set_tools` (recherche / téléchargement au démarrage)
    pub fn new(base: &Path, keep_cache: bool) -> Self {
        let cache = base.join("cache");
        // Sans cache persistant, on repart d'un dossier propre à chaque lancement. L'ancien est
        // d'abord mis de côté (instantané) puis effacé dans un fil : la lecture écrit déjà dans
        // le neuf, le vidage ne peut donc pas toucher à ce qu'elle télécharge.
        if !keep_cache {
            let aside = base.join(format!("{CACHE_ASIDE}{}", std::process::id()));
            if cache.exists() && std::fs::rename(&cache, &aside).is_err() {
                let _ = std::fs::remove_dir_all(&cache);
            }
        }
        let _ = std::fs::create_dir_all(&cache);
        let dir = base.to_path_buf();
        std::thread::spawn(move || startup_cleanup(&dir));
        Self { exe: Mutex::new(None), deno: Mutex::new(None), cookies: base.join("cookies.txt"), session: Mutex::new(None), cache, offline: crate::offline::Offline::new(base), gate: Default::default(), cooldown: Mutex::new((None, 0)), premium_refused: AtomicU32::new(0) }
    }

    pub fn set_tools(&self, t: &crate::tools::Tools) {
        *self.exe.lock().unwrap() = Some(t.ytdlp.clone());
        *self.deno.lock().unwrap() = t.deno.clone();
    }

    pub fn is_ready(&self) -> bool {
        self.exe.lock().unwrap().is_some()
    }

    /// Compte connecté : cookies.txt existe et contient une session Google complète.
    /// Une session tronquée (cookies principaux perdus) compte comme déconnectée :
    /// l'appli propose alors de se reconnecter au lieu d'échouer en silence.
    pub fn has_cookies(&self) -> bool {
        let Ok(mtime) = std::fs::metadata(&self.cookies).and_then(|m| m.modified()) else { return false };
        let mut cached = self.session.lock().unwrap();
        if let Some((t, ok)) = *cached {
            if t == mtime {
                return ok;
            }
        }
        let ok = std::fs::read_to_string(&self.cookies).map(|t| session_complete(&t)).unwrap_or(false);
        if !ok {
            crate::config::log("cookies.txt : session Google incomplète, reconnexion nécessaire");
        }
        *cached = Some((mtime, ok));
        ok
    }

    /// Copie jetable de cookies.txt pour un appel de yt-dlp. yt-dlp réécrit le fichier
    /// de cookies qu'on lui donne ; s'il recevait l'original, il pourrait y enregistrer
    /// une session appauvrie et déconnecter l'appli. Après l'appel, seuls les cookies
    /// renouvelés sont repris dans l'original (`cookies::merge_from_copy`).
    fn cookies_copy(&self) -> Option<PathBuf> {
        if !self.has_cookies() {
            return None;
        }
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = self.cookies.parent()?.join("cookies-ytdlp");
        let _ = std::fs::create_dir_all(&dir);
        // Ménage : copies laissées par les appels précédents
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for e in entries.flatten() {
                let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d > Duration::from_secs(900));
                if old {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let copy = dir.join(format!("{}-{n}.txt", std::process::id()));
        std::fs::copy(&self.cookies, &copy).ok()?;
        Some(copy)
    }

    /// Temps restant avant de pouvoir solliciter YouTube de nouveau
    pub fn cooldown_left(&self) -> Option<Duration> {
        let c = self.cooldown.lock().unwrap();
        c.0.and_then(|t| t.checked_duration_since(Instant::now()))
    }

    /// Trop de refus Premium de suite : plus de téléchargement avant `premium_retry`
    pub fn premium_hold(&self) -> bool {
        self.premium_refused.load(Ordering::Relaxed) >= PREMIUM_LIMIT
    }

    /// Un refus Premium n'a pas encore été effacé par un vrai téléchargement
    pub fn premium_refusing(&self) -> bool {
        self.premium_refused.load(Ordering::Relaxed) > 0
    }

    /// L'utilisateur relance la lecture ou reconnecte son compte : on réessaie
    pub fn premium_retry(&self) {
        self.premium_refused.store(0, Ordering::Relaxed);
    }

    fn pause_message(&self) -> Option<String> {
        self.cooldown_left().map(|d| format!("{PAUSE}{}", crate::i18n::trf("YouTube demande une pause : nouvel essai dans {} min.", &[&(d.as_secs() / 60 + 1).to_string()])))
    }

    /// `auth` : envoyer cookies.txt (seulement quand c'est utile : bibliothèque, audio Premium)
    fn cmd(&self) -> Result<Command, String> {
        self.cmd_with(true)
    }

    fn cmd_with(&self, auth: bool) -> Result<Command, String> {
        if let Some(m) = self.pause_message() {
            return Err(m);
        }
        let exe = self.exe.lock().unwrap().clone().ok_or(tr("Préparation de yt-dlp en cours, réessaie dans un instant."))?;
        let mut c = Command::new(exe);
        crate::tools::hide_console(&mut c);
        c.args(["--ignore-config"]);
        if let Some(d) = self.deno.lock().unwrap().as_ref() {
            c.arg("--js-runtimes").arg(format!("deno:{}", d.display()));
        }
        if auth {
            if let Some(copy) = self.cookies_copy() {
                c.arg("--cookies").arg(copy);
            }
        }
        Ok(c)
    }

    /// `quiet` : l'échec n'est pas noté ici, l'appelant écrit sa propre ligne dans le journal
    fn run(&self, c: Command, quiet: bool, limit: Duration) -> Result<String, String> {
        // Copie de cookies.txt donnée à yt-dlp (voir `cookies_copy`)
        let copy = c.get_args().skip_while(|a| *a != "--cookies").nth(1).map(PathBuf::from);
        let before = copy.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let out = crate::tools::run_limited(c, limit);
        if let Some(copy) = copy {
            // Cookies renouvelés par Google pendant l'appel : repris dans l'original (sauf
            // d'un yt-dlp arrêté à l'échéance ou jamais lancé : sa copie n'est pas fiable)
            if out.is_ok() {
                crate::cookies::merge_from_copy(&self.cookies, &copy, &before);
            }
            let _ = std::fs::remove_file(&copy);
        }
        let out = out.map_err(|e| {
            if e.kind() == std::io::ErrorKind::TimedOut {
                crate::config::log(&format!("yt-dlp : {e}"));
                return format!("yt-dlp ne répond plus ({e})");
            }
            format!("Impossible de lancer yt-dlp : {e}")
        })?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            if err.contains("cookies are no longer valid") {
                crate::config::log("yt-dlp : cookies du compte périmés");
            }
            // Sans les avertissements qui précèdent : un « 429 » réessayé n'est pas un blocage
            let err = &err[err.find("ERROR:").unwrap_or(0)..];
            let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("erreur inconnue");
            if !quiet {
                crate::config::log(&format!("yt-dlp : {}", last.trim()));
            }
            // Trop de requêtes / « confirm you're not a bot » : on lève le pied, de plus en plus longtemps
            let low = err.to_lowercase();
            if low.contains("429") || low.contains("too many requests") || low.contains("rate-limit") || low.contains("rate limit") || low.contains("not a bot") {
                let mut c = self.cooldown.lock().unwrap();
                c.1 = (c.1 * 2).clamp(120, 1800);
                c.0 = Some(Instant::now() + Duration::from_secs(c.1));
                crate::config::log(&format!("Frein anti-blocage : pause de {} s", c.1));
                drop(c);
                return Err(self.pause_message().unwrap_or_default());
            }
            return Err(last.trim().to_string());
        }
        self.cooldown.lock().unwrap().1 = 0;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Liste le contenu d'une playlist / recherche / radio sans rien télécharger.
    pub fn list(&self, url: &str, limit: usize) -> Result<Vec<Item>, String> {
        self.list_with(url, limit, true, false)
    }

    /// Comme `list`, pour un appelant qui note lui-même l'échec (une seule ligne au journal)
    pub fn list_quiet(&self, url: &str, limit: usize) -> Result<Vec<Item>, String> {
        self.list_with(url, limit, true, true)
    }

    fn list_with(&self, url: &str, limit: usize, auth: bool, quiet: bool) -> Result<Vec<Item>, String> {
        let mut c = self.cmd_with(auth)?;
        c.args(["--flat-playlist", "-J", "--playlist-end", &limit.to_string()]);
        c.arg(url);
        let out = self.run(c, quiet, LIST_LIMIT)?;
        let v: Value = serde_json::from_str(&out).map_err(|e| format!("Réponse yt-dlp illisible : {e}"))?;
        let entries = v["entries"].as_array().cloned().unwrap_or_default();
        Ok(entries.iter().filter_map(parse_entry).collect())
    }

    /// Recherche YouTube Music dans une section : songs, videos, albums, artists, community playlists
    pub fn search(&self, query: &str, section: &str) -> Result<Vec<Item>, String> {
        let url = format!("https://music.youtube.com/search?q={}#{}", url_encode(query), url_encode(section));
        // Données publiques : pas besoin du compte
        self.list_with(&url, 30, false, false)
    }

    /// Remplacements déjà trouvés pour les titres bloqués (identifiant → autre version)
    fn blocked_path(&self) -> PathBuf {
        self.cache.parent().unwrap_or(&self.cache).join("blocked.json")
    }

    pub fn known_alternative(&self, id: &str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = serde_json::from_str(&std::fs::read_to_string(self.blocked_path()).ok()?).ok()?;
        map.get(id).cloned()
    }

    fn remember_alternative(&self, id: &str, alt: &str) {
        static LOCK: Mutex<()> = Mutex::new(());
        let _g = LOCK.lock();
        let mut map: std::collections::HashMap<String, String> =
            std::fs::read_to_string(self.blocked_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        map.insert(id.to_string(), alt.to_string());
        if let Ok(s) = serde_json::to_string_pretty(&map) {
            crate::config::write_atomic(&self.blocked_path(), &s);
        }
    }

    /// Télécharge `alt` et l'enregistre sous l'identifiant d'origine `id` (le cache le retrouve ensuite)
    pub fn download_as(&self, id: &str, alt: &str) -> Result<PathBuf, String> {
        let p = self.download(alt)?;
        // Fichier gardé hors ligne : il reste à sa place
        if !p.starts_with(&self.cache) {
            return Ok(p);
        }
        let target = self.cache.join(format!("{id}.m4a"));
        match std::fs::rename(&p, &target) {
            Ok(()) => {
                // L'analyse éventuelle du fichier suit le même chemin
                let _ = std::fs::rename(p.with_extension("json"), target.with_extension("json"));
                Ok(target)
            }
            Err(_) => Ok(p),
        }
    }

    /// Titre bloqué (clip indisponible dans le pays, vidéo retirée…) : parmi les morceaux
    /// trouvés, on prend la même version du même artiste, comme le fait l'appli officielle,
    /// et on retient le choix pour la prochaine fois.
    pub fn download_alternative(&self, id: &str, title: &str, artist: &str, found: &[Track]) -> Result<PathBuf, String> {
        let alt = pick_alternative(id, title, artist, found).ok_or_else(|| "Video unavailable: aucune autre version trouvée".to_string())?;
        crate::config::log(&format!("{id} remplacé par {} « {} » ({})", alt.id, alt.title, alt.artist));
        let p = self.download_as(id, &alt.id)?;
        self.remember_alternative(id, &alt.id);
        Ok(p)
    }

    pub fn liked(&self) -> Result<Vec<Item>, String> {
        self.list_quiet("https://music.youtube.com/playlist?list=LM", 500)
    }

    /// Radio « mix » à partir d'un titre (comme la lecture auto de YT Music)
    pub fn radio(&self, video_id: &str) -> Result<Vec<Item>, String> {
        let url = format!("https://music.youtube.com/watch?v={video_id}&list=RDAMVM{video_id}");
        self.list_with(&url, 40, false, false)
    }

    /// Tente de récupérer les playlists du compte (dépend du support yt-dlp)
    pub fn my_playlists(&self) -> Result<Vec<Item>, String> {
        let items = self.list_quiet("https://www.youtube.com/feed/playlists", 200)?;
        Ok(items.into_iter().filter(|i| matches!(i, Item::Playlist { .. })).collect())
    }

    /// Télécharge l'audio (m4a/AAC, décodable sans ffmpeg) dans le cache. Bloquant.
    pub fn cache_dir(&self) -> &Path {
        &self.cache
    }

    pub fn download(&self, id: &str) -> Result<PathBuf, String> {
        if let Some(p) = self.offline.path(id) {
            return Ok(p);
        }
        let cached = self.cache.join(format!("{id}.m4a"));
        // Un fichier sans son analyse (.json) est un téléchargement interrompu : on le refait
        if cached.exists() {
            if cached.with_extension("json").exists() {
                return Ok(cached);
            }
            let _ = std::fs::remove_file(&cached);
        }
        let start = Instant::now();
        let mut r = self.download_with(id, None);
        let refused = |r: &Result<PathBuf, String>| r.as_ref().is_err_and(|e| is_premium_only(e)) && self.has_cookies();
        if refused(&r) {
            // Session peut-être périmée : renouvelée une seule fois pour tous les téléchargements en cours
            crate::config::log(&format!("{id} réservé Premium : renouvellement de la session"));
            if crate::login::refresh(start, "titre refusé comme réservé à Premium") {
                crate::config::log(&format!("{id} : session renouvelée, nouvel essai"));
                r = self.download_with(id, None);
            } else {
                crate::config::log(&format!("{id} : session non renouvelée (échec, impossible ou trop récent)"));
            }
        }
        if r.is_ok() {
            self.premium_retry();
        } else if refused(&r) {
            self.premium_refused.fetch_add(1, Ordering::Relaxed);
        }
        r
    }

    fn download_with(&self, id: &str, client: Option<&str>) -> Result<PathBuf, String> {
        let cached = self.cache.join(format!("{id}.m4a"));
        let mut c = self.cmd()?;
        if let Some(cl) = client {
            c.args(["--extractor-args", &format!("youtube:player_client={cl}")]);
        }
        // 141 = AAC 256k (Premium), 140 = AAC 128k
        c.args(["-f", "141/140/bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]"]);
        c.args(["--no-playlist", "--no-progress", "--no-part"]);
        c.args(["--print", "after_move:filepath", "-o"]);
        c.arg(self.cache.join("%(id)s.%(ext)s"));
        c.arg(format!("https://music.youtube.com/watch?v={id}"));
        let out = self.run(c, false, DOWNLOAD_LIMIT)?;
        let path = out.lines().rev().find(|l| !l.trim().is_empty()).map(|l| PathBuf::from(l.trim()));
        match path {
            Some(p) if p.exists() => Ok(p),
            _ if cached.exists() => Ok(cached),
            _ => Err("Fichier audio introuvable après téléchargement".into()),
        }
    }
}

fn parse_entry(e: &Value) -> Option<Item> {
    let url = e["url"].as_str().unwrap_or_default();
    let title = e["title"].as_str().unwrap_or("Sans titre").to_string();
    let ie = e["ie_key"].as_str().unwrap_or_default();
    let id = e["id"].as_str().unwrap_or_default();

    if ie == "YoutubeTab" || (url.contains("list=") && !url.contains("watch")) {
        return Some(Item::Playlist { title, url: url.to_string(), subtitle: String::new(), thumb: None });
    }
    if id.len() != 11 {
        return None;
    }
    let artist = e["artists"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|a| a.as_str())
        .or_else(|| e["artist"].as_str())
        .or_else(|| e["channel"].as_str())
        .or_else(|| e["uploader"].as_str())
        .unwrap_or("")
        .trim_end_matches(" - Topic")
        .to_string();
    Some(Item::Track(Track {
        id: id.to_string(),
        title,
        artist,
        duration: e["duration"].as_f64(),
    }))
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Meilleure autre version d'un titre : même titre de base, le plus de mots en commun
/// (« Isak Original Extended », « Radio Edit »…), et surtout le même artiste
pub fn pick_alternative(id: &str, title: &str, artist: &str, found: &[Track]) -> Option<Track> {
    let base = |s: &str| s.split(['(', '[']).next().unwrap_or_default().trim().to_lowercase();
    let words = |s: &str| -> Vec<String> { s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1).map(String::from).collect() };
    let want = base(title);
    if want.is_empty() {
        return None;
    }
    let want_words = words(title);
    let artists: Vec<String> = artist.split([',', '&']).map(|a| a.trim().to_lowercase()).filter(|a| !a.is_empty()).collect();
    found
        .iter()
        .filter(|t| t.id != id && base(&t.title).contains(&want))
        .map(|t| {
            let tw = words(&t.title);
            let common = want_words.iter().filter(|w| tw.contains(w)).count() as i32;
            let extra = tw.iter().filter(|w| !want_words.contains(w)).count() as i32;
            let ta = t.artist.to_lowercase();
            let same_artist = artists.iter().any(|a| ta.contains(a.as_str()) || a.contains(ta.as_str()) && !ta.is_empty());
            (common * 10 - extra * 3 + if same_artist { 40 } else { 0 }, t)
        })
        .max_by_key(|(score, _)| *score)
        .map(|(_, t)| t.clone())
}

#[cfg(test)]
mod tests {
    #[test]
    fn session_google() {
        let ligne = |n: &str| format!(".youtube.com\tTRUE\t/\tTRUE\t0\t{n}\tx\n");
        let tronquee: String = ["__Secure-3PAPISID", "__Secure-3PSID", "PREF"].iter().map(|n| ligne(n)).collect();
        assert!(!super::session_complete(&tronquee));
        let complete = format!("{tronquee}{}#HttpOnly_{}", ligne("SAPISID"), ligne("SID"));
        assert!(super::session_complete(&complete));
    }

    use super::*;
    fn t(id: &str, title: &str, artist: &str) -> Track {
        Track { id: id.into(), title: title.into(), artist: artist.into(), duration: None }
    }

    #[test]
    fn copies_de_cookies() {
        let alive = |pid| pid == 42;
        assert!(copy_in_use("42-3.txt", alive));
        // Processus disparu, ou nom qui n'est pas le nôtre : à effacer
        assert!(!copy_in_use("7-0.txt", alive));
        assert!(!copy_in_use("autre.txt", alive));
    }

    #[test]
    fn reserve_premium() {
        assert!(is_premium_only("ERROR: [youtube] abc: This video is only available to Music Premium members"));
        assert!(!is_premium_only("ERROR: [youtube] abc: Video unavailable"));
        // Deux refus de suite arrêtent les téléchargements, jusqu'à une relance
        let dir = std::env::temp_dir().join(format!("encoretube-premium-{}", std::process::id()));
        let yt = Ytdlp::new(&dir, true);
        yt.premium_refused.fetch_add(1, Ordering::Relaxed);
        assert!(!yt.premium_hold());
        yt.premium_refused.fetch_add(1, Ordering::Relaxed);
        assert!(yt.premium_hold());
        yt.premium_retry();
        assert!(!yt.premium_hold());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Les cas vus dans le journal : la bonne version et le bon artiste doivent gagner
    #[test]
    fn bonne_version() {
        let found = [
            t("a", "I Love My Sex (Radio Edit)", "Benassi Bros."),
            t("b", "I Love My Sex (Sfaction Remix Radio Edit)", "Benassi Bros."),
        ];
        assert_eq!(pick_alternative("x", "I Love My Sex (Sfaction Remix Radio Edit)", "Benassi Bros.", &found).unwrap().id, "b");
        let found = [t("a", "RUN AWAY", "Autre Artiste"), t("b", "Run Away", "Ian Storm")];
        assert_eq!(pick_alternative("x", "Run Away", "Ian Storm", &found).unwrap().id, "b");
        let found = [t("a", "Fever (feat. Mischa)", "Joachim Pastor"), t("b", "Fever (Aerial Version)", "Joachim Pastor")];
        assert_eq!(pick_alternative("x", "Fever (Aerial Version)", "Joachim Pastor", &found).unwrap().id, "b");
        let found = [t("a", "Satisfaction", "Benny Benassi"), t("b", "Satisfaction (Isak Original Extended)", "Benny Benassi")];
        assert_eq!(pick_alternative("x", "Satisfaction (Benny Benassi Presents the Biz, Isak Original Extended)", "Benny Benassi", &found).unwrap().id, "b");
    }
}
