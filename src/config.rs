use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SavedPlaylist {
    pub name: String,
    pub url: String,
    /// Pochettes (identifiants de titres) et nombre de titres, relevés au dernier chargement de la liste.
    /// Absents d'un ancien config.json, et omis tant qu'ils sont inconnus.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum EndMode {
    /// Titres du même style choisis par YouTube
    #[default]
    Radio,
    /// Recommence la file depuis le début
    Loop,
    /// S'arrête
    Stop,
    /// Répète le titre en cours
    One,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    /// Fond et accent aux couleurs du titre en cours
    #[default]
    Pochette,
    /// Couleurs fixes de la marque (rose, violet, cyan)
    Aurore,
    /// Sans couleur (style Linear pur)
    Sobre,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Durée du fondu enchaîné en secondes (0 = désactivé)
    pub crossfade_secs: f32,
    /// Volume 0.0 – 1.0
    pub volume: f32,
    /// Courbe de volume progressive (plus de finesse à bas volume)
    pub ratio_volume: bool,
    /// Couper les silences de début et de fin (fondu sans trou)
    pub trim_silence: bool,
    /// Égaliser le volume entre les titres
    pub normalize: bool,
    /// Lancer avec Windows
    pub autostart: bool,
    /// Démarrer caché dans la zone de notification (lancement avec Windows)
    pub start_minimized: bool,
    /// Reprendre la file et la position au lancement
    pub resume_on_start: bool,
    /// Que faire à la fin de la file : radio, boucle ou arrêt
    pub end_mode: EndMode,
    /// La croix : faux = quitter l'appli, vrai = la cacher dans la zone de notification
    pub close_to_tray_v2: bool,
    /// Le bouton réduire : faux = barre des tâches, vrai = zone de notification
    pub minimize_to_tray: bool,
    /// Langue : 0 = auto (Windows), 1 = français, 2 = anglais
    pub language: u8,
    /// Cache audio persistant en Mo (0 = cache temporaire, vidé à chaque lancement)
    pub cache_mb: u32,
    /// Notification Windows au changement de titre (fenêtre en arrière-plan)
    pub notify: bool,
    /// Lancer un titre pendant son téléchargement
    pub stream_play: bool,
    /// Précharger les 3 titres suivants (sinon seulement le suivant, peu avant la fin)
    pub preload_ahead: bool,
    /// Automix : caler les temps pendant le fondu
    pub automix_sync: bool,
    /// Style de transition : 0 = fondu, 1 = mélange, 2 = montée
    pub transition: u8,
    /// Aléatoire intelligent (tempos proches à la suite)
    pub smart_shuffle: bool,
    /// Afficher « Écoute… » sur Discord
    pub discord_enabled: bool,
    /// ID d'application Discord personnalisé (vide = celui de EncoreTube)
    pub discord_client_id: String,
    /// Chemin de yt-dlp (vide = yt-dlp.exe à côté de l'appli, sinon celui du PATH)
    pub ytdlp_path: String,
    pub playlists: Vec<SavedPlaylist>,
    /// Dernière mise à jour automatique de yt-dlp (jour depuis 1970)
    pub last_tool_update: u64,
    /// Dernière vérification d'une nouvelle version de l'appli (jour depuis 1970)
    pub last_update_check: u64,
    /// L'écran d'accueil a déjà été fermé une fois
    pub welcomed: bool,
    /// Panneau « À suivre » visible
    pub show_queue: bool,
    /// Couleurs de l'interface : pochette, aurore ou sobre
    pub color_mode: ColorMode,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            crossfade_secs: 6.0,
            volume: 0.8,
            ratio_volume: true,
            trim_silence: true,
            normalize: true,
            autostart: false,
            start_minimized: true,
            resume_on_start: true,
            end_mode: EndMode::Radio,
            close_to_tray_v2: false,
            minimize_to_tray: false,
            language: 0,
            cache_mb: 0,
            notify: false,
            stream_play: true,
            preload_ahead: true,
            automix_sync: true,
            transition: 1,
            smart_shuffle: true,
            discord_enabled: true,
            discord_client_id: String::new(),
            ytdlp_path: String::new(),
            playlists: Vec::new(),
            last_tool_update: 0,
            last_update_check: 0,
            welcomed: false,
            show_queue: true,
            color_mode: ColorMode::Pochette,
        }
    }
}

/// Dossier de l'exécutable : l'appli est portable, tout est rangé à côté.
pub fn base_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Dernier contenu connu de config.json
static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// config.json illisible et non copié : on ne l'écrase pas
static NO_SAVE: AtomicBool = AtomicBool::new(false);

fn config_path() -> PathBuf {
    base_dir().join("config.json")
}

/// Application Discord de EncoreTube (identifiant public, pas un secret).
pub const DEFAULT_DISCORD_ID: &str = "1581332544635412552";

impl Config {
    pub fn automix(&self) -> crate::player::Automix {
        crate::player::Automix { sync: self.automix_sync, style: self.transition, smart_shuffle: self.smart_shuffle }
    }

    /// ID Discord à utiliser (vide = Rich Presence désactivé)
    pub fn discord_id(&self) -> String {
        if !self.discord_enabled {
            return String::new();
        }
        let custom = self.discord_client_id.trim();
        if custom.is_empty() { DEFAULT_DISCORD_ID.to_string() } else { custom.to_string() }
    }

    pub fn load() -> Self {
        let mut tries = 0;
        let read = loop {
            let r = match std::fs::read_to_string(config_path()) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let cfg = Self::default();
                    cfg.save();
                    return cfg;
                }
                Ok(s) => serde_json::from_str::<Self>(&s).map(|cfg| (cfg, s)).map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            tries += 1;
            if r.is_ok() || tries == 5 {
                break r;
            }
            // Fichier peut-être occupé un instant (antivirus, autre processus)
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        let cfg = match read {
            Ok((cfg, text)) => {
                NO_SAVE.store(false, Ordering::Relaxed);
                *LAST.lock().unwrap() = text;
                cfg
            }
            Err(e) => {
                log(&format!("config.json illisible, réglages par défaut : {e}"));
                // Sans copie de secours, on n'écrase pas le fichier d'origine
                if let Err(e) = std::fs::copy(config_path(), base_dir().join("config.json.bad")) {
                    log(&format!("Copie dans config.json.bad impossible, réglages non enregistrés cette fois : {e}"));
                    NO_SAVE.store(true, Ordering::Relaxed);
                }
                Self::default()
            }
        };
        // Complète le fichier (nouveaux réglages) pour qu'il soit modifiable à la main
        cfg.save();
        cfg
    }

    /// N'écrit le fichier que s'il a changé
    pub fn save(&self) {
        if NO_SAVE.load(Ordering::Relaxed) {
            return;
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let mut last = LAST.lock().unwrap();
            if *last != s && write_atomic(&config_path(), &s) {
                *last = s;
            }
        }
    }
}

/// Écrit à côté (.tmp) puis renomme : une coupure ne laisse jamais un fichier à moitié écrit
pub fn write_atomic(path: &std::path::Path, text: &str) -> bool {
    use std::io::Write;
    // Deux fils peuvent écrire le même fichier (interface et télécommande)
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = LOCK.lock();
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id())); // deux processus au lancement : chacun le sien
    let res = std::fs::File::create(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|_| f.sync_all()))
        .and_then(|_| std::fs::rename(&tmp, path));
    if let Err(e) = &res {
        let _ = std::fs::remove_file(&tmp);
        log(&format!("Écriture de {} impossible : {e}", path.display()));
    }
    res.is_ok()
}

/// Réglage changé depuis la télécommande (fondu, volume) : écrit ici, car l'interface
/// (qui enregistre d'habitude les réglages) ne tourne pas quand la fenêtre est cachée
pub fn patch(key: &str, value: f32) {
    if NO_SAVE.load(Ordering::Relaxed) {
        return;
    }
    // Même verrou que `save`, tenu de la lecture à l'écriture : aucun réglage perdu entre les deux
    let mut last = LAST.lock().unwrap();
    let Some(s) = std::fs::read_to_string(config_path()).ok().and_then(|s| patch_text(&s, key, value)) else { return };
    if *last != s && write_atomic(&config_path(), &s) {
        *last = s;
    }
}

/// config.json avec un réglage changé, réécrit comme `save` (pour que `LAST` reste comparable)
fn patch_text(text: &str, key: &str, value: f32) -> Option<String> {
    let mut v: serde_json::Value = serde_json::from_str(text).ok()?;
    *v.as_object_mut()?.get_mut(key)? = value.into();
    serde_json::to_string_pretty(&serde_json::from_value::<Config>(v).ok()?).ok()
}

pub fn today() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86_400).unwrap_or(0)
}

/// Journal des erreurs (encoretube.log à côté de l'appli, limité à ~512 Ko)
pub fn log(msg: &str) {
    use std::io::Write;
    let path = base_dir().join("encoretube.log");
    if std::fs::metadata(&path).map(|m| m.len() > 512 * 1024).unwrap_or(false) {
        let _ = std::fs::rename(&path, base_dir().join("encoretube.old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{}] {msg}", local_time());
    }
}

/// Date et heure locales, lisibles dans le journal
#[cfg(windows)]
fn local_time() -> String {
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}
#[cfg(not(windows))]
fn local_time() -> String {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0).to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn ecriture_atomique() {
        let dir = std::env::temp_dir().join(format!("encoretube-atomic-{}", std::process::id()));
        let (p, blocked) = (dir.join("a.json"), dir.join("dossier"));
        std::fs::create_dir_all(blocked.join("plein")).unwrap();
        assert!(super::write_atomic(&p, "ancien") && super::write_atomic(&p, "neuf"));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "neuf");
        // Échec (la cible est un dossier) : signalé, sans laisser de .tmp
        assert!(!super::write_atomic(&blocked, "x"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn playlist_ancienne_et_nouvelle() {
        // Ancien fichier : sans pochettes ni compteur, et réécrit à l'identique
        let old = r#"{"name":"Mix","url":"u"}"#;
        let p: super::SavedPlaylist = serde_json::from_str(old).unwrap();
        assert!(p.covers.is_empty() && p.count.is_none());
        assert_eq!(serde_json::to_string(&p).unwrap(), old);
        // Nouveau fichier : relu en entier
        let p: super::SavedPlaylist = serde_json::from_str(r#"{"name":"Mix","url":"u","covers":["a"],"count":3}"#).unwrap();
        assert_eq!((p.covers.len(), p.count), (1, Some(3)));
    }

    #[test]
    fn reglage_de_la_telecommande() {
        let text = serde_json::to_string_pretty(&super::Config::default()).unwrap();
        let out = super::patch_text(&text, "volume", 0.25).unwrap();
        let cfg: super::Config = serde_json::from_str(&out).unwrap();
        assert_eq!(cfg.volume, 0.25);
        // Même forme que `save` : le reste est intact, et rien à réécrire ensuite
        assert_eq!(out, serde_json::to_string_pretty(&cfg).unwrap());
        assert_eq!(out.lines().count(), text.lines().count());
        // Réglage inconnu ou fichier illisible : on n'écrit rien
        assert!(super::patch_text(&text, "inconnu", 1.0).is_none());
        assert!(super::patch_text("{", "volume", 1.0).is_none());
    }
}
