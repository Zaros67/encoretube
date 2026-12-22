use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize)]
pub struct SavedPlaylist {
    pub name: String,
    pub url: String,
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
        let cfg = std::fs::read_to_string(config_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Écrit le fichier au premier lancement pour qu'il soit modifiable à la main
        Self::save(&cfg);
        cfg
    }

    /// N'écrit le fichier que s'il a changé
    pub fn save(&self) {
        static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let mut last = LAST.lock().unwrap();
            if *last != s {
                let _ = std::fs::write(config_path(), &s);
                *last = s;
            }
        }
    }
}

/// Durée du fondu changée depuis la télécommande : écrite tout de suite, car l'interface
/// (qui enregistre d'habitude les réglages) ne tourne pas quand la fenêtre est cachée
pub fn patch_crossfade(secs: f32) {
    let Some(mut v) = std::fs::read_to_string(config_path()).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()) else { return };
    v["crossfade_secs"] = secs.into();
    if let Ok(s) = serde_json::to_string_pretty(&v) {
        let _ = std::fs::write(config_path(), s);
    }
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
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{secs}] {msg}");
    }
}
