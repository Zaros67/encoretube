//! Actions d'écriture sur le compte (j'aime, ajout à une playlist) via l'API interne
//! de YouTube Music, signée avec les cookies du compte (SAPISIDHASH), comme le site web.
//! yt-dlp ne sait que lire : c'est la seule partie qui parle directement à YouTube.

use crate::ytdlp::{Item, Track};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const ORIGIN: &str = "https://music.youtube.com";
const CLIENT_VERSION: &str = "1.20251210.01.00";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";

pub struct YtApi {
    cookies: PathBuf,
}

impl YtApi {
    pub fn new(cookies: PathBuf) -> Self {
        Self { cookies }
    }

    /// Lit cookies.txt (format Netscape) : seulement les cookies YouTube
    /// (avec le texte lu, pour repérer un fichier changé pendant la requête)
    fn read_cookies(&self) -> Result<(HashMap<String, String>, String), String> {
        let text = std::fs::read_to_string(&self.cookies).map_err(|_| "cookies.txt introuvable".to_string())?;
        let mut map = HashMap::new();
        for line in text.lines() {
            let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() >= 7 && f[0].ends_with("youtube.com") {
                map.insert(f[5].to_string(), f[6].trim().to_string());
            }
        }
        if map.is_empty() {
            return Err("cookies.txt ne contient aucun cookie YouTube".into());
        }
        Ok((map, text))
    }

    fn post(&self, endpoint: &str, body: Value) -> Result<Value, String> {
        self.post_with(endpoint, body, true)
    }

    /// `auth = false` : requête anonyme (recherche publique, sans exposer le compte).
    /// Session refusée : on la renouvelle en silence, puis on relance la requête une fois.
    fn post_with(&self, endpoint: &str, body: Value, auth_needed: bool) -> Result<Value, String> {
        let start = std::time::Instant::now();
        match self.send(endpoint, body.clone(), auth_needed) {
            Err(e) if auth_needed && e.contains("refuse la connexion") && crate::login::refresh(start, "session refusée par l'API de YouTube") => self.send(endpoint, body, auth_needed),
            r => r,
        }
    }

    fn send(&self, endpoint: &str, mut body: Value, auth_needed: bool) -> Result<Value, String> {
        let (cookies, seen) = if auth_needed { self.read_cookies()? } else { Default::default() };
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let mut auth = Vec::new();
        for (name, label) in [("SAPISID", "SAPISIDHASH"), ("__Secure-1PAPISID", "SAPISID1PHASH"), ("__Secure-3PAPISID", "SAPISID3PHASH")] {
            if let Some(v) = cookies.get(name) {
                let hash = sha1_smol::Sha1::from(format!("{ts} {v} {ORIGIN}")).digest().to_string();
                auth.push(format!("{label} {ts}_{hash}"));
            }
        }
        if auth.is_empty() && auth_needed {
            return Err("cookies.txt sans cookie de connexion (SAPISID) : refais l'export en étant connecté".into());
        }
        let cookie_header = cookies.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ");

        body["context"] = json!({
            "client": { "clientName": "WEB_REMIX", "clientVersion": CLIENT_VERSION, "hl": "fr", "gl": "FR" }
        });
        let url = format!("{ORIGIN}/youtubei/v1/{endpoint}?prettyPrint=false");
        let mut req = crate::tools::http_api()
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Origin", ORIGIN)
            .header("X-Origin", ORIGIN)
            .header("Referer", "https://music.youtube.com/")
            .header("User-Agent", UA);
        if !auth.is_empty() {
            req = req.header("X-Goog-AuthUser", "0").header("Cookie", &cookie_header).header("Authorization", auth.join(" "));
        }
        let resp = req.send(body.to_string());
        match resp {
            Ok(mut r) => {
                let updates: Vec<_> = r.headers().get_all("set-cookie").iter().filter_map(|h| h.to_str().ok()).filter_map(crate::cookies::parse_set_cookie).collect();
                let text = r.body_mut().read_to_string().unwrap_or_default();
                let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                // YouTube a répondu comme à un visiteur : la session n'est plus reconnue
                if auth_needed && logged_out(&v) {
                    return Err("YouTube refuse la connexion : reconnecte ton compte".into());
                }
                // Cookies de session renouvelés par Google : on les garde, comme un navigateur
                // (jamais ceux d'une réponse « déconnecté », qui abîmeraient la session)
                if auth_needed {
                    crate::cookies::merge(&self.cookies, &updates, &seen);
                }
                Ok(v)
            }
            Err(ureq::Error::StatusCode(401 | 403)) => Err("YouTube refuse la connexion : refais l'export de cookies.txt".into()),
            Err(e) => Err(format!("YouTube a refusé l'action : {e}")),
        }
    }

    pub fn like(&self, video_id: &str, on: bool) -> Result<(), String> {
        let ep = if on { "like/like" } else { "like/removelike" };
        self.post(ep, json!({ "target": { "videoId": video_id } })).map(|_| ())
    }

    /// Crée une playlist privée sur le compte (avec un premier titre éventuel) ; renvoie son identifiant
    pub fn create_playlist(&self, title: &str, video_ids: &[String]) -> Result<String, String> {
        let r = self.post(
            "playlist/create",
            json!({ "title": title, "description": "", "privacyStatus": "PRIVATE", "videoIds": video_ids }),
        )?;
        r["playlistId"].as_str().map(String::from).ok_or_else(|| "YouTube n'a pas créé la playlist".to_string())
    }

    pub fn add_to_playlist(&self, playlist_id: &str, video_id: &str) -> Result<(), String> {
        let id = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
        let r = self.post(
            "browse/edit_playlist",
            json!({
                "playlistId": id,
                "actions": [{ "action": "ACTION_ADD_VIDEO", "addedVideoId": video_id, "dedupeOption": "DEDUPE_OPTION_SKIP" }]
            }),
        )?;
        match r["status"].as_str() {
            Some("STATUS_SUCCEEDED") | None => Ok(()),
            Some(s) => Err(format!("Ajout refusé ({s}) : la playlist est-elle bien à toi ?")),
        }
    }
}

impl YtApi {
    /// Vérifie que YouTube accepte la session de ce cookies.txt (Err si elle est refusée).
    /// Appelé par le processus de connexion : `send`, pour ne pas relancer un renouvellement.
    pub fn check_session(&self) -> Result<(), String> {
        let v = self.send("browse", json!({ "browseId": "FEmusic_liked_playlists" }), true)?;
        if v.is_null() { Err("réponse illisible".into()) } else { Ok(()) }
    }

    /// Playlists de la bibliothèque (titre, URL), via la page « Playlists » de YT Music
    pub fn library_playlists(&self) -> Result<Vec<(String, String)>, String> {
        let r = self.post("browse", json!({ "browseId": "FEmusic_liked_playlists" }))?;
        let mut out = Vec::new();
        collect_playlists(&r, &mut out);
        if out.is_empty() {
            return Err("aucune playlist trouvée dans la réponse".into());
        }
        Ok(out)
    }
}

/// Filtres de la recherche YouTube Music (les mêmes que le site)
fn search_params(section: &str) -> Option<&'static str> {
    Some(match section {
        "songs" => "EgWKAQIIAWoKEAoQAxAEEAkQBQ==",
        "albums" => "EgWKAQIYAWoKEAoQAxAEEAkQBQ==",
        "artists" => "EgWKAQIgAWoKEAoQAxAEEAkQBQ==",
        "community playlists" => "EgeKAQQoAEABagoQChADEAQQCRAF",
        _ => return None,
    })
}

impl YtApi {
    /// Recherche d'albums, d'artistes ou de playlists (yt-dlp n'en donne pas les noms)
    pub fn search(&self, query: &str, section: &str) -> Result<Vec<Item>, String> {
        let params = search_params(section).ok_or("section inconnue")?;
        let r = self.post_with("search", json!({ "query": query, "params": params }), false)?;
        let mut out = Vec::new();
        collect_items(&r, &mut out);
        Ok(out)
    }

    /// Recherche de titres avec leur artiste (yt-dlp ne le donne pas dans ses résultats)
    pub fn search_songs(&self, query: &str) -> Result<Vec<Track>, String> {
        Ok(self.search(query, "songs")?.into_iter().filter_map(|i| if let Item::Track(t) = i { Some(t) } else { None }).collect())
    }

    /// Transforme un album / artiste en liste lisible par yt-dlp (adresse de playlist)
    /// Paroles d'un titre (texte, source), si YouTube Music en a
    pub fn lyrics(&self, video_id: &str) -> Result<Option<(String, String)>, String> {
        let next = self.post_with("next", json!({ "videoId": video_id }), false)?;
        let Some(bid) = find_str(&next, &|s| s.starts_with("MPLYt")) else { return Ok(None) };
        let r = self.post_with("browse", json!({ "browseId": bid }), false)?;
        let shelf = find_key(&r, "musicDescriptionShelfRenderer");
        let Some(shelf) = shelf else { return Ok(None) };
        let text = text_runs(&shelf["description"]);
        let source = text_runs(&shelf["footer"]);
        Ok((!text.trim().is_empty()).then_some((text, source)))
    }

    /// Titres d'une playlist via l'API de YT Music (avec le compte : marche aussi
    /// pour les playlists privées). Secours quand yt-dlp ne la trouve pas.
    pub fn playlist_tracks(&self, playlist_id: &str, limit: usize) -> Result<Vec<Item>, String> {
        let browse_id = if playlist_id.starts_with("VL") { playlist_id.to_string() } else { format!("VL{playlist_id}") };
        let mut r = self.post("browse", json!({ "browseId": browse_id }))?;
        if let Some(alert) = find_alert(&r) {
            return Err(alert);
        }
        let mut out = Vec::new();
        for _ in 0..20 {
            let before = out.len();
            collect_items(&r, &mut out);
            if out.len() >= limit || out.len() == before {
                break;
            }
            let Some(token) = continuation_token(&r) else { break };
            r = self.post("browse", json!({ "continuation": token }))?;
        }
        out.retain(|i| matches!(i, Item::Track(_)));
        out.truncate(limit);
        if out.is_empty() {
            return Err("playlist vide ou introuvable".into());
        }
        Ok(out)
    }

    pub fn resolve(&self, kind: &str, id: &str) -> Result<String, String> {
        let r = self.post_with("browse", json!({ "browseId": id }), false)?;
        let found = match kind {
            // Album : sa playlist audio « OLAK5uy_… »
            "album" => find_str(&r, &|s| s.starts_with("OLAK5uy_")).map(|s| s.to_string()),
            // Artiste : la playlist « Titres » (lien « Tout afficher » du premier rayon)
            _ => find_shelf_playlist(&r),
        };
        found
            .map(|pid| format!("https://music.youtube.com/playlist?list={pid}"))
            .ok_or_else(|| "liste introuvable pour cet élément".to_string())
    }
}

fn text_runs(v: &Value) -> String {
    v["runs"].as_array().map(|a| a.iter().filter_map(|r| r["text"].as_str()).collect::<String>()).unwrap_or_default()
}

fn collect_items(v: &Value, out: &mut Vec<Item>) {
    match v {
        Value::Object(m) => {
            if let Some(it) = m.get("musicResponsiveListItemRenderer") {
                let cols = &it["flexColumns"];
                let title = text_runs(&cols[0]["musicResponsiveListItemFlexColumnRenderer"]["text"]);
                let subtitle = text_runs(&cols[1]["musicResponsiveListItemFlexColumnRenderer"]["text"]);
                let nav = &it["navigationEndpoint"]["browseEndpoint"];
                let id = nav["browseId"].as_str().unwrap_or_default();
                let page = nav["browseEndpointContextSupportedConfigs"]["browseEndpointContextMusicConfig"]["pageType"].as_str().unwrap_or_default();
                let thumb = it["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"]
                    .as_array()
                    .and_then(|a| a.last())
                    .and_then(|t| t["url"].as_str())
                    .map(|s| s.to_string());
                // Titre (morceau) : identifiant vidéo, artiste et durée dans la 2e colonne
                let video = it["playlistItemData"]["videoId"]
                    .as_str()
                    .or_else(|| cols[0]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"][0]["navigationEndpoint"]["watchEndpoint"]["videoId"].as_str());
                if let (Some(vid), true) = (video, id.is_empty()) {
                    if !title.is_empty() {
                        // Pages de playlist : la durée est dans une colonne fixe à part
                        let fixed = text_runs(&it["fixedColumns"][0]["musicResponsiveListItemFixedColumnRenderer"]["text"]);
                        let subtitle = if !subtitle.contains(':') && fixed.contains(':') { format!("{subtitle} • {fixed}") } else { subtitle };
                        out.push(Item::Track(song_from(vid, &title, &subtitle)));
                    }
                    return;
                }
                let url = if page.contains("ALBUM") {
                    format!("ytm:album:{id}")
                } else if page.contains("ARTIST") || id.starts_with("UC") {
                    format!("ytm:artist:{id}")
                } else if let Some(pid) = id.strip_prefix("VL") {
                    format!("https://music.youtube.com/playlist?list={pid}")
                } else {
                    String::new()
                };
                if !title.is_empty() && !url.is_empty() {
                    out.push(Item::Playlist { title, url, subtitle, thumb });
                }
                return;
            }
            for x in m.values() {
                collect_items(x, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_items(x, out)),
        _ => {}
    }
}

/// Premier objet trouvé sous la clé `key`, à n'importe quelle profondeur
fn find_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(key).or_else(|| m.values().find_map(|x| find_key(x, key))),
        Value::Array(a) => a.iter().find_map(|x| find_key(x, key)),
        _ => None,
    }
}

/// `logged_in = 0` dans le suivi de la réponse : requête traitée comme déconnectée
fn logged_out(v: &Value) -> bool {
    v["responseContext"]["serviceTrackingParams"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|s| s["params"].as_array().into_iter().flatten())
        .any(|p| p["key"] == "logged_in" && p["value"] == "0")
}

/// Jeton de la page suivante d'une liste (ancien et nouveau format de l'API)
fn continuation_token(v: &Value) -> Option<String> {
    match v {
        Value::Object(m) => {
            if let Some(t) = m.get("continuationCommand").and_then(|c| c["token"].as_str()) {
                return Some(t.to_string());
            }
            if let Some(t) = m.get("nextContinuationData").and_then(|c| c["continuation"].as_str()) {
                return Some(t.to_string());
            }
            m.values().find_map(continuation_token)
        }
        Value::Array(a) => a.iter().find_map(continuation_token),
        _ => None,
    }
}

/// Message d'erreur affiché par YouTube dans la réponse (« Cette playlist n'existe pas »…)
fn find_alert(v: &Value) -> Option<String> {
    match v {
        Value::Object(m) => {
            if let Some(a) = m.get("alertRenderer").or_else(|| m.get("alertWithButtonRenderer")) {
                if a["type"].as_str() == Some("ERROR") {
                    let t = text_runs(&a["text"]);
                    let t = if t.is_empty() { a["text"]["simpleText"].as_str().unwrap_or_default().to_string() } else { t };
                    return Some(if t.is_empty() { "YouTube refuse cette playlist".into() } else { t });
                }
            }
            m.values().find_map(find_alert)
        }
        Value::Array(a) => a.iter().find_map(find_alert),
        _ => None,
    }
}

fn find_str<'a>(v: &'a Value, pred: &dyn Fn(&str) -> bool) -> Option<&'a str> {
    match v {
        Value::String(s) if pred(s) => Some(s),
        Value::Object(m) => m.values().find_map(|x| find_str(x, pred)),
        Value::Array(a) => a.iter().find_map(|x| find_str(x, pred)),
        _ => None,
    }
}

/// Premier rayon de la page artiste (« Titres ») : identifiant de sa playlist complète
fn find_shelf_playlist(v: &Value) -> Option<String> {
    match v {
        Value::Object(m) => {
            if let Some(shelf) = m.get("musicShelfRenderer") {
                let candidates = [
                    &shelf["bottomEndpoint"]["browseEndpoint"]["browseId"],
                    &shelf["title"]["runs"][0]["navigationEndpoint"]["browseEndpoint"]["browseId"],
                ];
                for c in candidates {
                    if let Some(id) = c.as_str() {
                        return Some(id.strip_prefix("VL").unwrap_or(id).to_string());
                    }
                }
                // Pas de lien : on prend la playlist d'un des titres du rayon
                if let Some(pid) = find_str(shelf, &|s| s.starts_with("OLAK5uy_") || s.starts_with("PL") || s.starts_with("RDCLAK")) {
                    return Some(pid.to_string());
                }
            }
            m.values().find_map(find_shelf_playlist)
        }
        Value::Array(a) => a.iter().find_map(find_shelf_playlist),
        _ => None,
    }
}

fn collect_playlists(v: &Value, out: &mut Vec<(String, String)>) {
    match v {
        Value::Object(m) => {
            if let Some(item) = m.get("musicTwoRowItemRenderer") {
                let title = item["title"]["runs"][0]["text"].as_str().unwrap_or_default();
                let id = item["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str().unwrap_or_default();
                if let Some(pid) = id.strip_prefix("VL") {
                    if !title.is_empty() && pid != "LM" && pid != "SE" && !out.iter().any(|(_, u)| u.ends_with(pid)) {
                        out.push((title.to_string(), format!("https://music.youtube.com/playlist?list={pid}")));
                    }
                }
            }
            for x in m.values() {
                collect_playlists(x, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_playlists(x, out)),
        _ => {}
    }
}

/// Extrait l'ID d'une URL de playlist (…?list=PLxxxx)
pub fn playlist_id(url: &str) -> Option<String> {
    let q = url.split_once("list=")?.1;
    let id = q.split(['&', '#']).next()?;
    (!id.is_empty()).then(|| id.to_string())
}

/// « Artiste • Album • 3:45 » (parfois précédé de « Titre • ») → morceau
fn song_from(id: &str, title: &str, subtitle: &str) -> Track {
    let parts: Vec<&str> = subtitle.split(" • ").map(str::trim).collect();
    let kinds = ["Titre", "Song", "Vidéo", "Video", "Morceau"];
    let artist = parts.iter().find(|p| !kinds.contains(p)).map(|s| s.to_string()).unwrap_or_default();
    let duration = parts.last().and_then(|d| {
        let mut secs = 0f64;
        for x in d.split(':') {
            secs = secs * 60.0 + x.parse::<f64>().ok()?;
        }
        d.contains(':').then_some(secs)
    });
    Track { id: id.to_string(), title: title.to_string(), artist, duration }
}

#[cfg(test)]
mod tests {
    #[test]
    fn page_de_playlist() {
        let v = serde_json::json!({ "contents": { "x": [
            { "musicResponsiveListItemRenderer": {
                "playlistItemData": { "videoId": "abc" },
                "flexColumns": [
                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Titre A" }] } } },
                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Artiste A" }] } } }
                ],
                "fixedColumns": [{ "musicResponsiveListItemFixedColumnRenderer": { "text": { "runs": [{ "text": "3:30" }] } } }]
            } },
            { "continuationItemRenderer": { "continuationEndpoint": { "continuationCommand": { "token": "TOK" } } } }
        ] } });
        let mut out = Vec::new();
        super::collect_items(&v, &mut out);
        match &out[0] {
            crate::ytdlp::Item::Track(t) => {
                assert_eq!((t.title.as_str(), t.artist.as_str(), t.duration), ("Titre A", "Artiste A", Some(210.0)))
            }
            _ => panic!(),
        }
        assert_eq!(super::continuation_token(&v).as_deref(), Some("TOK"));
        let err = serde_json::json!({ "alerts": [{ "alertWithButtonRenderer": { "type": "ERROR", "text": { "simpleText": "La playlist n'existe pas." } } }] });
        assert_eq!(super::find_alert(&err).as_deref(), Some("La playlist n'existe pas."));
        let anonyme = serde_json::json!({ "responseContext": { "serviceTrackingParams": [{ "service": "GFEEDBACK", "params": [{ "key": "logged_in", "value": "0" }] }] } });
        assert!(super::logged_out(&anonyme));
        assert!(!super::logged_out(&v));
    }

    #[test]
    fn sous_titre_de_morceau() {
        let t = super::song_from("x", "Satisfaction", "Benny Benassi • Hypnotica • 4:47");
        assert_eq!(t.artist, "Benny Benassi");
        assert_eq!(t.duration, Some(287.0));
        let t = super::song_from("x", "Run Away", "Titre • Ian Storm • Run Away • 3:12");
        assert_eq!(t.artist, "Ian Storm");
    }
}
