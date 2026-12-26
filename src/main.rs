#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod analysis;
mod audio_cache;
mod fx;
mod history;
mod i18n;
mod config;
mod cookies;
mod connect;
mod login;
mod mini;
mod notify;
mod offline;
mod player;
mod remote;
mod screens;
mod single;
mod stream;
mod thumbs;
mod tools;
mod ui_kit;
mod update;
mod views;
mod ytapi;
mod ytdlp;

use crate::i18n::{tr, trf};
use config::{Config, SavedPlaylist};
use eframe::egui;
use player::{Cmd, Shared};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use ytdlp::{Item, Track, Ytdlp};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Adresse du code source (vide tant que le projet n'est pas publié)
const REPO_URL: &str = "";

/// Taille de fenêtre imposée pour les captures (YTM_SIZE=1280x800)
fn demo_size() -> Option<[f32; 2]> {
    let v = std::env::var("YTM_SIZE").ok()?;
    let (w, h) = v.split_once('x')?;
    Some([w.parse().ok()?, h.parse().ok()?])
}

/// Une liste chargée avec succès depuis moins longtemps n'est pas redemandée à l'ouverture
const FRESH: std::time::Duration = std::time::Duration::from_secs(120);
/// Attente avant de retenter une mise à jour (yt-dlp, appli) qui a échoué
const UPDATE_RETRY: std::time::Duration = std::time::Duration::from_secs(1800);

fn is_fresh(loaded: Option<Instant>, now: Instant) -> bool {
    loaded.is_some_and(|t| now.saturating_duration_since(t) < FRESH)
}

/// Remet dans la liste des titres likés reçue de YouTube les j'aime changés ici pendant son
/// chargement (`changed` : identifiant, liké ?). `old` : l'ancienne liste en mémoire, où
/// trouver le titre à remettre. false si un titre liké n'a pas pu être remis.
fn keep_recent_likes<'a>(items: &mut Vec<Item>, old: &[Item], changed: impl Iterator<Item = (&'a str, bool)>) -> bool {
    let is = |i: &Item, id: &str| matches!(i, Item::Track(t) if t.id == id);
    let mut complete = true;
    for (id, liked) in changed {
        match (liked, items.iter().position(|i| is(i, id))) {
            (false, Some(i)) => drop(items.remove(i)),
            (true, None) => match old.iter().find(|i| is(i, id)) {
                Some(t) => items.insert(0, t.clone()),
                None => complete = false,
            },
            _ => {}
        }
    }
    complete
}

/// Paroles : (texte, source), None si le titre n'en a pas
type LyricsResult = Result<Option<(String, String)>, String>;

/// Fenêtre cachée dans la zone de notification : plus aucun rendu
static HIDDEN: AtomicBool = AtomicBool::new(false);

fn hide_window(h: isize) {
    HIDDEN.store(true, Ordering::Relaxed);
    win::hide(h);
}

fn show_window(h: isize, ctx: &egui::Context) {
    HIDDEN.store(false, Ordering::Relaxed);
    win::show(h);
    ctx.request_repaint();
}

fn main() -> eframe::Result {
    // Processus de connexion Google (fenêtre à part, lancée par l'appli)
    if std::env::args().any(|a| a == "--login") {
        std::process::exit(login::run(icon_rgba(32), std::env::args().any(|a| a == "--silent")));
    }
    // Après une mise à jour, l'ancienne version se ferme : on attend qu'elle libère la place
    let after_update = std::env::args().any(|a| a == "--updated");
    let mut tries = 0;
    // Le mode démo tourne à côté de l'appli déjà ouverte, sans la réafficher
    let demo = std::env::var("YTM_DEMO").is_ok();
    let lock = loop {
        if demo {
            break None;
        }
        match single::acquire() {
            single::Instance::Primary(l) => break l,
            single::Instance::Secondary if after_update && tries < 30 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            single::Instance::Secondary => return Ok(()), // l'instance déjà ouverte se réaffiche
        }
    };
    // Lu une seule fois, et seulement par l'instance qui reste ouverte
    let cfg = Config::load();
    i18n::apply(cfg.language);
    std::thread::spawn(update::cleanup);
    std::panic::set_hook(Box::new(|info| {
        config::log(&format!("PLANTAGE : {info}"));
    }));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("EncoreTube")
            .with_app_id("encoretube")
            .with_inner_size(demo_size().unwrap_or([1180.0, 720.0]))
            .with_min_inner_size([820.0, 520.0])
            .with_icon(app_icon(64)),
        persist_window: true,
        ..Default::default()
    };
    let r = eframe::run_native("EncoreTube", options, Box::new(move |cc| Ok(Box::new(App::new(cc, lock, cfg)))));
    if let Err(e) = &r {
        config::log(&format!("Erreur fatale : {e}"));
    }
    r
}

// ---------------------------------------------------------------------------
// Fenêtre : cacher / réafficher (zone de notification)
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    use std::process::Command;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE};

    pub fn hide(hwnd: isize) {
        unsafe { ShowWindow(hwnd as _, SW_HIDE) };
    }
    pub fn show(hwnd: isize) {
        unsafe {
            ShowWindow(hwnd as _, SW_RESTORE);
            SetForegroundWindow(hwnd as _);
        }
    }

    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

    const APPROVED_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

    /// Entrée laissée par l'ancien nom de l'appli : Some(démarrage réduit) si elle existe
    /// et n'est pas désactivée dans le Gestionnaire des tâches
    pub fn old_autostart() -> Option<bool> {
        use std::os::windows::process::CommandExt;
        let query = |key: &str| {
            let out = Command::new("reg").creation_flags(0x0800_0000).args(["query", key, "/v", "YTM Lite"]).output().ok()?;
            out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
        };
        let run = query(RUN_KEY)?;
        if query(APPROVED_KEY).is_some_and(|s| startup_disabled(&s)) {
            return None;
        }
        Some(run.contains("--minimized"))
    }

    /// Réponse de `reg query` sur StartupApproved : premier octet impair = désactivé
    pub fn startup_disabled(out: &str) -> bool {
        out.split("REG_BINARY").nth(1).and_then(|v| u8::from_str_radix(v.trim().get(..2)?, 16).ok()).is_some_and(|b| b & 1 == 1)
    }

    /// Ajoute / retire EncoreTube des programmes lancés avec Windows
    pub fn set_autostart(on: bool, minimized: bool) -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        // Ancien nom de l'appli : on retire son entrée pour ne pas lancer deux fois
        let _ = Command::new("reg").creation_flags(0x0800_0000).args(["delete", RUN_KEY, "/v", "YTM Lite", "/f"]).output();
        let mut c = Command::new("reg");
        c.creation_flags(0x0800_0000);
        if on {
            let val = format!("\"{}\"{}", exe.display(), if minimized { " --minimized" } else { "" });
            c.args(["add", RUN_KEY, "/v", "EncoreTube", "/t", "REG_SZ", "/d", &val, "/f"]);
        } else {
            c.args(["delete", RUN_KEY, "/v", "EncoreTube", "/f"]);
        }
        let out = c.output().map_err(|e| e.to_string())?;
        if out.status.success() || !on { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
    }

    /// Barre de progression dans le bouton de la barre des tâches
    pub struct Taskbar {
        tb: windows::Win32::UI::Shell::ITaskbarList3,
        hwnd: isize,
    }

    impl Taskbar {
        pub fn new(hwnd: isize) -> Option<Self> {
            use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
            use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let tb: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok()?;
                tb.HrInit().ok()?;
                Some(Self { tb, hwnd })
            }
        }

        /// state : 0 = rien, 1 = lecture (vert), 2 = pause (jaune)
        pub fn set(&self, state: u8, done: u64, total: u64) {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::Shell::{TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED};
            let h = HWND(self.hwnd as *mut core::ffi::c_void);
            let flag = match state {
                1 => TBPF_NORMAL,
                2 => TBPF_PAUSED,
                _ => TBPF_NOPROGRESS,
            };
            unsafe {
                let _ = self.tb.SetProgressState(h, flag);
                if state > 0 {
                    let _ = self.tb.SetProgressValue(h, done, total.max(1));
                }
            }
        }
    }
}
#[cfg(not(windows))]
mod win {
    pub fn hide(_: isize) {}
    pub fn show(_: isize) {}
    pub fn old_autostart() -> Option<bool> {
        None
    }
    pub fn set_autostart(_: bool, _: bool) -> Result<(), String> {
        Ok(())
    }
    pub struct Taskbar;
    impl Taskbar {
        pub fn new(_: isize) -> Option<Self> {
            None
        }
        pub fn set(&self, _: u8, _: u64, _: u64) {}
    }
}

fn get_hwnd(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Icône de l'appli (PNG intégré au binaire)
fn icon_rgba(size: u32) -> Vec<u8> {
    let bytes: &[u8] = if size <= 32 { include_bytes!("../assets/icon32.png") } else { include_bytes!("../assets/icon64.png") };
    image::load_from_memory(bytes)
        .map(|i| i.resize_exact(size, size, image::imageops::FilterType::Triangle).to_rgba8().into_raw())
        .unwrap_or_else(|_| vec![255; (size * size * 4) as usize])
}

/// Icône du mini-lecteur, décodée une seule fois (demandée à chaque image)
fn mini_icon() -> Arc<egui::IconData> {
    static ICON: std::sync::OnceLock<Arc<egui::IconData>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| Arc::new(app_icon(32))).clone()
}

fn app_icon(size: u32) -> egui::IconData {
    egui::IconData { rgba: icon_rgba(size), width: size, height: size }
}

// ---------------------------------------------------------------------------
// Application
// ---------------------------------------------------------------------------

enum Job {
    /// Résultat d'une action sur le compte (j'aime, ajout playlist)
    Action(Result<String, String>),
    PlaylistCreated(Result<(String, String), String>, Option<String>),
    LikeFailed(String, bool, String),
    /// Contenu d'une liste : numéro de la demande, éléments
    Results(u64, Result<Vec<Item>, String>),
    Imported(Result<Vec<(String, String)>, String>),
    Tools(Result<tools::Tools, String>),
    ToolsUpdated(Result<String, String>),
    YtdlpVersion(String),
    /// Titres likés (cœurs et liste) : numéro de compte de la demande, éléments
    Liked(u64, Result<Vec<Item>, String>),
    /// Démarrage auto repris de l'ancien nom de l'appli (true = démarrage réduit)
    Autostart(bool),
    LoginFinished(bool),
    /// Session reçue de l'extension : (premier compte connecté, autre session que celle en place)
    ExtensionCookies(bool, bool),
    /// Résultat d'une recherche : numéro de la demande, requête, onglet, éléments
    Search(u64, String, usize, Result<Vec<Item>, String>),
    UpdateFound(Result<Option<update::UpdateInfo>, String>),
    UpdateInstalled(Result<(), String>),
    Lyrics(String, Result<Option<(String, String)>, String>),
    /// J'aime, fondu et volume changés depuis la télécommande (déjà appliqués, l'interface se met à jour)
    RemoteLiked(String, bool),
    RemoteCrossfade(f32),
    RemoteVolume(f32),
}

/// D'où vient la liste affichée (pour la recharger ou la garder en mémoire)
#[derive(Clone, PartialEq, Eq, Hash)]
enum Source {
    Liked,
    History,
    Playlist(String),
    Artist(String),
}

/// Liste quittée en ouvrant un artiste ou un album (retour arrière)
struct Page {
    source: Option<Source>,
    nav: String,
    title: String,
    results: Vec<Item>,
    search: Option<views::SearchState>,
    filter: String,
    busy: bool,
    load_error: bool,
}

struct Background {
    id: String,
    tex: egui::TextureHandle,
}

struct App {
    cfg: Config,
    yt: Arc<Ytdlp>,
    tx: Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
    hwnd: Option<isize>,
    _tray: Option<TrayIcon>,

    job_tx: Sender<Job>,
    job_rx: Receiver<Job>,
    /// La liste affichée est en cours de chargement
    busy: bool,
    importing: bool,
    /// Numéro de la dernière demande de liste : une réponse plus ancienne est ignorée
    req: u64,
    load_error: bool,
    source: Option<Source>,
    /// Titres likés et playlists déjà ouverts : affichés tout de suite, rafraîchis derrière.
    /// Avec l'heure du dernier chargement réussi (None : à redemander à la prochaine ouverture)
    lists: std::collections::HashMap<Source, (Vec<Item>, Option<Instant>)>,
    ctx: egui::Context,
    /// Chargement des titres likés en cours (un seul à la fois, partagé entre cœurs et liste)
    liked_loading: bool,
    /// Heure de sa demande
    liked_at: Instant,
    /// Numéro du compte : une réponse demandée avant un changement de compte est jetée
    liked_gen: Arc<std::sync::atomic::AtomicU64>,
    /// Demande de liste (`req`) qui attend ce chargement pour s'afficher
    liked_wait: Option<u64>,
    /// Mise à jour en échec (yt-dlp, appli) : prochain essai
    tool_retry: Option<Instant>,
    update_retry: Option<Instant>,
    back: Option<Page>,
    error: String,

    results: Vec<Item>,
    results_title: String,
    selected_nav: String,
    new_pl_name: String,
    new_pl_url: String,
    show_add: bool,
    /// Formulaire « + » : 0 = créer une playlist, 1 = ajouter par URL
    add_mode: usize,
    /// Fenêtre « Nouvelle playlist » ouverte pour ce titre
    create_for: Option<Track>,
    seek_drag: Option<f64>,
    thumbs: thumbs::Thumbs,

    bg: Option<Background>,
    bg_prev: Option<Background>,
    bg_since: Instant,
    demo: Option<Shared>,
    api: Arc<ytapi::YtApi>,
    liked: HashSet<String>,
    /// Titres dont le j'aime a été changé ici : une liste demandée avant ne l'écrase pas
    like_changed: std::collections::HashMap<String, Instant>,
    hide_on_start: bool,
    taskbar: Option<win::Taskbar>,
    taskbar_tried: bool,
    taskbar_last: (u8, u64),
    logo: egui::TextureHandle,
    tools: Option<tools::Tools>,
    tools_status: Arc<Mutex<String>>,
    ytdlp_version: String,
    splash: Option<screens::Splash>,
    show_welcome: bool,
    tools_failed: bool,
    login_running: bool,
    pending_liked: bool,
    show_ext: bool,
    view: View,
    palette: Option<views::Palette>,
    toasts: Vec<views::Toast>,
    last_status: String,
    aura: egui::TextureHandle,
    art_color: Option<egui::Color32>,
    search: Option<views::SearchState>,
    auto_login: bool,
    login_cancelled: bool,
    update: Option<update::UpdateInfo>,
    updating: bool,
    update_manual: bool,
    /// Filtre de la liste affichée
    filter: String,
    /// Écoutés récemment (accueil), relu toutes les 5 s
    recent: Vec<Track>,
    recent_at: Option<std::time::Instant>,
    /// Glisser-déposer dans la file : (titre déplacé, emplacement visé)
    queue_drag: Option<(usize, usize)>,
    /// Titre glissé : si la file change pendant le geste, on l'annule
    queue_drag_id: String,
    /// Suppression d'un téléchargement à confirmer (clé de la liste)
    offline_delete: Option<String>,
    /// Mini-lecteur ouvert
    mini: bool,
    mini_shown: bool,
    mini_state: Arc<mini::Mini>,
    /// Tempo des titres analysés (copie légère de l'état du lecteur)
    bpm: Arc<std::collections::HashMap<String, f32>>,
    /// Panneau de droite : paroles au lieu de la file
    show_lyrics: bool,
    /// Paroles du titre affiché : (id, None = chargement, Some(Ok(None)) = pas de paroles)
    lyrics: Option<(String, Option<LyricsResult>)>,
    /// Télécommande locale (panneau Kestrel)
    remote: Arc<remote::Remote>,
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Home,
    List,
    Settings,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, lock: Option<std::net::TcpListener>, cfg: Config) -> Self {
        ui_kit::setup_style(&cc.egui_ctx);
        let yt = Arc::new(Ytdlp::new(&config::base_dir(), cfg.cache_mb > 0));
        let hwnd = get_hwnd(cc);
        let minimized = std::env::args().any(|a| a == "--minimized");

        // Second lancement → réafficher cette fenêtre
        if let (Some(l), Some(h)) = (lock, hwnd) {
            let ctx = cc.egui_ctx.clone();
            single::listen(l, move || show_window(h, &ctx));
        }

        // Outils (yt-dlp, Deno) : recherche et téléchargement en arrière-plan
        let (job_tx, job_rx) = channel();

        // Extension « EncoreTube Connect » : dossier à charger dans Chrome + réception de la session
        connect::install_extension_files();
        {
            let (tx, ctx) = (job_tx.clone(), cc.egui_ctx.clone());
            connect::listen(move |new, changed| {
                let _ = tx.send(Job::ExtensionCookies(new, changed));
                ctx.request_repaint();
            });
        }
        let tools_status = Arc::new(Mutex::new(tr("Préparation de yt-dlp…").to_string()));
        {
            let (yt, tx, ctx, status, custom) = (yt.clone(), job_tx.clone(), cc.egui_ctx.clone(), tools_status.clone(), cfg.ytdlp_path.clone());
            std::thread::spawn(move || {
                let r = tools::ensure(&custom, &|m| {
                    *status.lock().unwrap() = m.to_string();
                    ctx.request_repaint();
                });
                match &r {
                    Ok(t) => yt.set_tools(t),
                    Err(e) => config::log(e),
                }
                let _ = tx.send(Job::Tools(r));
                ctx.request_repaint();
            });
        }

        let ctx = cc.egui_ctx.clone();
        let api = Arc::new(ytapi::YtApi::new(config::base_dir().join("cookies.txt")));
        let (tx, shared) = player::spawn(
            yt.clone(),
            player::Settings {
                volume: cfg.volume,
                ratio_volume: cfg.ratio_volume,
                trim_silence: cfg.trim_silence,
                normalize: cfg.normalize,
                resume: if cfg.resume_on_start { player::load_state() } else { None },
                crossfade: cfg.crossfade_secs,
                end_mode: cfg.end_mode,
                discord_id: cfg.discord_id(),
                cache_mb: cfg.cache_mb,
                notify: cfg.notify,
                stream: cfg.stream_play,
                preload_ahead: cfg.preload_ahead,
                automix: cfg.automix(),
                api: api.clone(),
                hwnd,
            },
            move || {
                if !HIDDEN.load(Ordering::Relaxed) {
                    ctx.request_repaint_after(std::time::Duration::from_millis(250));
                }
                if mini::OPEN.load(Ordering::Relaxed) {
                    ctx.request_repaint_of(mini::id());
                }
            },
        );

        let tray = if cfg!(windows) { build_tray(tx.clone(), hwnd, cc.egui_ctx.clone()) } else { None };

        let mini_state = mini::Mini::new(shared.clone(), tx.clone());
        let remote = {
            let ctx = cc.egui_ctx.clone();
            remote::Remote::spawn(tx.clone(), job_tx.clone(), shared.clone(), api.clone(), yt.clone(), move || ctx.request_repaint())
        };
        remote.sync(&cfg.playlists, cfg.crossfade_secs, cfg.volume);
        let mut app = Self {
            cfg,
            yt,
            tx,
            shared,
            hwnd,
            _tray: tray,
            job_tx,
            job_rx,
            busy: false,
            importing: false,
            req: 0,
            load_error: false,
            source: None,
            lists: Default::default(),
            ctx: cc.egui_ctx.clone(),
            liked_loading: false,
            liked_at: Instant::now(),
            liked_gen: Default::default(),
            liked_wait: None,
            tool_retry: None,
            update_retry: None,
            back: None,
            error: String::new(),
            results: Vec::new(),
            results_title: String::new(),
            selected_nav: String::new(),
            new_pl_name: String::new(),
            new_pl_url: String::new(),
            show_add: false,
            add_mode: 0,
            create_for: None,
            seek_drag: None,
            thumbs: thumbs::Thumbs::new(&cc.egui_ctx),
            bg: None,
            bg_prev: None,
            bg_since: Instant::now(),
            demo: None,
            api: api.clone(),
            liked: HashSet::new(),
            like_changed: Default::default(),
            hide_on_start: minimized,
            taskbar: None,
            taskbar_tried: false,
            taskbar_last: (255, 0),
            logo: cc.egui_ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied([64, 64], &icon_rgba(64)), egui::TextureOptions::LINEAR),
            tools: None,
            tools_status,
            ytdlp_version: String::new(),
            splash: (!minimized).then(|| screens::Splash::new(&cc.egui_ctx)),
            show_welcome: false,
            tools_failed: false,
            login_running: false,
            pending_liked: false,
            show_ext: false,
            view: View::Home,
            palette: None,
            toasts: Vec::new(),
            last_status: String::new(),
            aura: screens::make_aura(&cc.egui_ctx),
            art_color: None,
            search: None,
            auto_login: false,
            login_cancelled: false,
            update: None,
            updating: false,
            update_manual: false,
            filter: String::new(),
            recent: Vec::new(),
            recent_at: None,
            queue_drag: None,
            queue_drag_id: String::new(),
            offline_delete: None,
            mini: false,
            mini_shown: false,
            mini_state: mini_state.clone(),
            bpm: Arc::default(),
            show_lyrics: false,
            lyrics: None,
            remote,
        };
        let demo = std::env::var("YTM_DEMO").is_ok();
        if !demo {
            // reg.exe est lent : dans un fil, pas pendant l'ouverture de la fenêtre
            let (mut on, mut min, tx, ctx) = (app.cfg.autostart, app.cfg.start_minimized, app.job_tx.clone(), cc.egui_ctx.clone());
            std::thread::spawn(move || {
                // Démarrage auto activé sous l'ancien nom « YTM Lite » : repris une fois
                if !on {
                    if let Some(minimized) = win::old_autostart() {
                        (on, min) = (true, minimized);
                        let _ = tx.send(Job::Autostart(minimized));
                        ctx.request_repaint();
                    }
                }
                // Garde le chemin de l'exe à jour dans le démarrage auto (si l'appli a été déplacée)
                if on {
                    if let Err(e) = win::set_autostart(true, min) {
                        config::log(&format!("démarrage auto : {e}"));
                    }
                }
            });
        }
        if demo {
            app.setup_demo(&cc.egui_ctx);
            app.show_welcome = std::env::var("YTM_WELCOME").is_ok();
            app.mini = std::env::var("YTM_MINI").is_ok();
            if std::env::var("YTM_NEWPL").is_ok() {
                app.create_for = app.demo.as_ref().and_then(|d| d.queue.first().cloned());
            }
            app.show_lyrics = std::env::var("YTM_LYRICS").is_ok();
            *app.remote.demo.lock().unwrap() = app.demo.clone();
        } else if !app.yt.has_cookies() {
            app.show_welcome = true;
            // Tout premier lancement : la fenêtre Google s'ouvre d'elle-même après l'intro
            app.auto_login = !app.cfg.welcomed && !minimized;
        }
        app
    }

    fn load(&mut self, ctx: &egui::Context, title: &str, source: Source) {
        self.search = None;
        self.back = None;
        self.selected_nav = title.to_string();
        self.results_title = title.to_string();
        // Liste gardée hors ligne : affichée tout de suite, même sans réseau
        let saved = || offline_key(&source).map(|k| self.yt.offline.tracks(k).into_iter().map(Item::Track).collect());
        let cached = self.lists.get(&source);
        let fresh = is_fresh(cached.and_then(|c| c.1), Instant::now());
        self.results = cached.map(|c| c.0.clone()).or_else(saved).unwrap_or_default();
        self.filter.clear();
        self.view = View::List;
        self.source = Some(source);
        if fresh {
            // Chargée à l'instant : pas de nouvelle demande (le bouton recharger la refait).
            // Une réponse encore en route pour la liste quittée est ignorée.
            self.req += 1;
            self.busy = false;
            self.load_error = false;
        } else {
            self.fetch(ctx);
        }
    }

    /// Demande le contenu de la liste affichée (en arrière-plan)
    fn fetch(&mut self, ctx: &egui::Context) {
        let Some(source) = self.source.clone() else { return };
        self.req += 1;
        self.busy = true;
        self.load_error = false;
        if source == Source::Liked {
            // Même chargement que celui des cœurs : la liste attend son résultat
            self.liked_wait = Some(self.req);
            self.load_liked(false);
            return;
        }
        let (yt, api, tx, ctx, req) = (self.yt.clone(), self.api.clone(), self.job_tx.clone(), ctx.clone(), self.req);
        std::thread::spawn(move || {
            let r = match &source {
                Source::Liked => liked_tracks(&api, &yt),
                Source::History => Ok(history::load().into_iter().map(Item::Track).collect()),
                Source::Playlist(url) => playlist_items(&api, &yt, url),
                Source::Artist(name) => artist_tracks(&api, &yt, name),
            };
            let _ = tx.send(Job::Results(req, r));
            ctx.request_repaint();
        });
    }

    /// Charge les titres likés du compte, pour les cœurs et pour la liste. Un seul chargement
    /// à la fois : une demande pendant qu'il tourne attend simplement son résultat.
    /// `startup` : au lancement, la session est d'abord renouvelée en silence.
    fn load_liked(&mut self, startup: bool) {
        if std::mem::replace(&mut self.liked_loading, true) {
            return;
        }
        self.liked_at = Instant::now();
        let (yt, api, tx, remote, ctx) = (self.yt.clone(), self.api.clone(), self.job_tx.clone(), self.remote.clone(), self.ctx.clone());
        let (gens, gen) = (self.liked_gen.clone(), self.liked_gen.load(Ordering::Relaxed));
        std::thread::spawn(move || {
            if startup {
                login::refresh(Instant::now(), "lancement de l'appli");
            }
            let r = liked_tracks(&api, &yt);
            // Compte changé ou déconnecté entre-temps : réponse de l'ancien compte, jetée
            if gens.load(Ordering::Relaxed) != gen {
                return;
            }
            if let Ok(items) = &r {
                // Fenêtre cachée, l'interface ne tourne plus : la télécommande reçoit les cœurs d'ici
                let ids: Vec<String> = items.iter().filter_map(|i| if let Item::Track(t) = i { Some(t.id.clone()) } else { None }).collect();
                remote.add_liked(&ids);
            }
            let _ = tx.send(Job::Liked(gen, r));
            ctx.request_repaint();
        });
    }

    /// J'aime changé dans l'appli : la liste gardée en mémoire suit tout de suite, sans
    /// attendre YouTube (`track` inconnu : le titre est seulement retiré)
    fn cache_like(&mut self, id: &str, track: Option<Track>, on: bool) {
        let Some((items, _)) = self.lists.get_mut(&Source::Liked) else { return };
        items.retain(|i| !matches!(i, Item::Track(t) if t.id == id));
        if let (true, Some(t)) = (on, track) {
            items.insert(0, Item::Track(t));
        }
    }

    /// Relance le chargement de la liste ou de l'onglet de recherche affiché
    fn reload(&mut self, ctx: &egui::Context) {
        match self.search.as_ref().map(|s| s.tab) {
            Some(tab) => self.show_search_tab(ctx, tab),
            None => self.fetch(ctx),
        }
    }

    fn show_result(&mut self, r: Result<Vec<Item>, String>) {
        self.busy = false;
        self.load_error = r.is_err();
        match r {
            Ok(items) => self.results = items,
            Err(e) => self.error = e.trim_start_matches(ytdlp::PAUSE).to_string(),
        }
    }

    /// Ouvre un artiste ou un album en gardant la liste quittée pour le retour arrière
    fn open_from_list(&mut self, open: impl FnOnce(&mut Self)) {
        if self.view != View::List {
            open(self);
            return;
        }
        let (req, old) = (self.req, self.back.take());
        let page = Page {
            source: self.source.clone(),
            nav: self.selected_nav.clone(),
            title: self.results_title.clone(),
            results: self.results.clone(),
            search: self.search.clone(),
            filter: self.filter.clone(),
            busy: self.busy,
            load_error: self.load_error,
        };
        open(self);
        // Rien d'ouvert, ou la même page : l'ancien retour reste valable
        self.back = if self.req == req || self.source == page.source { old } else { Some(page) };
    }

    fn go_back(&mut self, ctx: &egui::Context) {
        if self.view != View::List {
            return;
        }
        let Some(p) = self.back.take() else { return };
        self.req += 1;
        self.source = p.source;
        self.selected_nav = p.nav;
        self.results_title = p.title;
        self.results = p.results;
        self.search = p.search;
        self.filter = p.filter;
        self.busy = false;
        self.load_error = p.load_error;
        // Quittée avant la fin du chargement : sa réponse a été ignorée, on redemande
        if p.busy {
            self.reload(ctx);
        }
    }

    /// Changement de compte : plus rien de l'ancien en mémoire, réponses en route ignorées
    fn forget_lists(&mut self) {
        self.lists.clear();
        self.back = None;
        self.results.clear();
        self.req += 1;
        self.busy = false;
        self.liked_gen.fetch_add(1, Ordering::Relaxed);
        self.liked_loading = false;
        self.liked_wait = None;
    }

    /// Titres likés (playlist « LM » du compte)
    pub fn open_liked(&mut self, ctx: &egui::Context) {
        self.load(ctx, tr("Titres likés"), Source::Liked);
    }

    fn open_playlist(&mut self, ctx: &egui::Context, name: &str, url: &str) {
        self.load(ctx, name, Source::Playlist(url.to_string()));
    }

    fn poll_jobs(&mut self) {
        while let Ok(job) = self.job_rx.try_recv() {
            match job {
                // Résultat d'une liste qu'on a quittée entre-temps : on l'ignore
                Job::Results(req, _) if req != self.req => {}
                Job::Search(req, q, tab, r) => {
                    if let (Ok(items), Some(s)) = (&r, &mut self.search) {
                        if s.query == q {
                            s.cache.insert(tab, items.clone());
                        }
                    }
                    if req == self.req {
                        self.show_result(r);
                    }
                }
                Job::Results(_, r) => {
                    if let (Ok(items), Some(source)) = (&r, &self.source) {
                        // Gardées en mémoire : seulement les listes de la barre latérale
                        let keep = match source {
                            Source::Liked => true,
                            Source::Playlist(url) => self.cfg.playlists.iter().any(|p| p.url == *url),
                            _ => false,
                        };
                        if keep {
                            self.lists.insert(source.clone(), (items.clone(), Some(Instant::now())));
                        }
                    }
                    self.show_result(r);
                }
                Job::Imported(Ok(items)) => {
                    self.importing = false;
                    let mut added = 0;
                    for (title, url) in items {
                        if !self.cfg.playlists.iter().any(|p| p.url == url) {
                            self.cfg.playlists.push(SavedPlaylist { name: title, url, ..Default::default() });
                            added += 1;
                        }
                    }
                    self.cfg.save();
                    self.error = trf("{} playlist(s) importée(s).", &[&added.to_string()]);
                }
                Job::PlaylistCreated(Ok((name, id)), first) => {
                    self.cfg.playlists.insert(0, SavedPlaylist { name: name.clone(), url: format!("https://music.youtube.com/playlist?list={id}"), ..Default::default() });
                    self.cfg.save();
                    self.error = match first {
                        Some(t) => trf("Playlist « {} » créée avec « {} ».", &[&name, &t]),
                        None => trf("Playlist « {} » créée.", &[&name]),
                    };
                }
                Job::PlaylistCreated(Err(e), _) => self.error = trf("Création impossible : {}", &[&e]),
                Job::Action(Ok(msg)) => self.error = msg,
                Job::Action(Err(e)) => {
                    // Ajout refusé : les listes en mémoire (où il a été montré) sont à revérifier
                    self.lists.values_mut().for_each(|l| l.1 = None);
                    self.error = e;
                }
                Job::LikeFailed(id, was_on, e) => {
                    if let Some(l) = self.lists.get_mut(&Source::Liked) {
                        l.1 = None;
                    }
                    self.like_changed.remove(&id);
                    self.remote.set_liked(&id, !was_on);
                    if was_on { self.liked.remove(&id); } else { self.liked.insert(id); }
                    self.error = e;
                }
                Job::Imported(Err(e)) => {
                    self.importing = false;
                    self.error = trf("Import impossible ({}). Ajoute tes playlists par URL.", &[&e]);
                }
                Job::Tools(Ok(t)) => {
                    *self.tools_status.lock().unwrap() = String::new();
                    self.on_tools_ready(t, true);
                }
                Job::Tools(Err(e)) => {
                    self.tools_failed = true;
                    *self.tools_status.lock().unwrap() = e;
                }
                Job::ToolsUpdated(r) => {
                    // Jour noté seulement si la mise à jour a pu se faire ; sinon nouvel essai plus
                    // tard. yt-dlp installé ailleurs (winget) : rien à retenter.
                    let ours = self.tools.as_ref().is_some_and(|t| t.ytdlp.starts_with(config::base_dir()));
                    if r.is_ok() || !ours {
                        self.cfg.last_tool_update = config::today();
                        self.cfg.save();
                    } else {
                        self.tool_retry = Some(Instant::now() + UPDATE_RETRY);
                    }
                    match r {
                        Ok(msg) => {
                            config::log(&format!("yt-dlp -U : {msg}"));
                            self.refresh_ytdlp_version();
                        }
                        Err(e) => config::log(&format!("yt-dlp -U : {e}")),
                    }
                }
                Job::YtdlpVersion(v) => self.ytdlp_version = v,
                Job::UpdateFound(r) => {
                    let manual = std::mem::take(&mut self.update_manual);
                    // Jour noté seulement si GitHub a répondu ; sinon nouvel essai plus tard
                    match &r {
                        Ok(_) => {
                            self.cfg.last_update_check = config::today();
                            self.cfg.save();
                        }
                        Err(e) if self.cfg.last_update_check != config::today() => {
                            config::log(&format!("Vérification de mise à jour impossible : {e}"));
                            self.update_retry = Some(Instant::now() + UPDATE_RETRY);
                        }
                        Err(_) => {}
                    }
                    match r {
                        Ok(Some(info)) => {
                            self.error = trf("EncoreTube {} est disponible.", &[&info.version]);
                            self.update = Some(info);
                        }
                        Ok(None) if manual => self.error = tr("EncoreTube est à jour.").into(),
                        Err(e) if manual => self.error = trf("Vérification impossible : {}", &[&e]),
                        _ => {}
                    }
                }
                Job::UpdateInstalled(Ok(())) => {
                    // Nouvelle version en place : on sauvegarde, on relance, on quitte
                    self.cfg.save();
                    let (done_tx, done_rx) = channel();
                    let _ = self.tx.send(Cmd::Quit(done_tx));
                    let _ = done_rx.recv_timeout(std::time::Duration::from_millis(800));
                    update::relaunch();
                    std::process::exit(0);
                }
                Job::Lyrics(id, r) => {
                    if let Some((cur, slot)) = &mut self.lyrics {
                        if *cur == id {
                            *slot = Some(r);
                        }
                    }
                }
                Job::UpdateInstalled(Err(e)) => {
                    self.updating = false;
                    self.error = trf("Mise à jour impossible : {}", &[&e]);
                }
                // Demandés avant un changement de compte : ignorés
                Job::Liked(gen, _) if gen != self.liked_gen.load(Ordering::Relaxed) => {}
                Job::Liked(_, r) => {
                    self.liked_loading = false;
                    let r = r.map(|mut items| {
                        // 10 s de marge : le j'aime envoyé juste avant la demande peut ne pas y figurer
                        let recent = |id: &str| self.like_changed.get(id).is_some_and(|at| *at + std::time::Duration::from_secs(10) > self.liked_at);
                        for it in &items {
                            if let Item::Track(t) = it {
                                if !recent(&t.id) {
                                    self.liked.insert(t.id.clone());
                                }
                            }
                        }
                        // La télécommande a reçu la liste brute : on y remet les choix faits entre-temps
                        for id in self.like_changed.keys() {
                            self.remote.set_liked(id, self.liked.contains(id));
                        }
                        // Et la liste garde les j'aime faits pendant qu'elle chargeait ; sinon elle
                        // n'est pas « fraîche » et sera redemandée à la prochaine ouverture
                        let old = self.lists.remove(&Source::Liked).map(|l| l.0).unwrap_or_default();
                        let changed = self.like_changed.keys().filter(|id| recent(id)).map(|id| (id.as_str(), self.liked.contains(id)));
                        let at = keep_recent_likes(&mut items, &old, changed).then(Instant::now);
                        self.lists.insert(Source::Liked, (items.clone(), at));
                        items
                    });
                    if self.liked_wait.take() == Some(self.req) {
                        self.show_result(r);
                    }
                }
                Job::Autostart(minimized) => {
                    self.cfg.autostart = true;
                    self.cfg.start_minimized = minimized;
                    self.cfg.save();
                }
                Job::RemoteLiked(id, on) => {
                    let track = self.shared.lock().unwrap().queue.iter().find(|t| t.id == id).cloned();
                    self.cache_like(&id, track, on);
                    self.like_changed.insert(id.clone(), Instant::now());
                    if on { self.liked.insert(id); } else { self.liked.remove(&id); }
                }
                Job::RemoteCrossfade(s) => {
                    self.cfg.crossfade_secs = s;
                    self.cfg.save();
                }
                Job::RemoteVolume(v) => self.cfg.volume = v, // la télécommande l'écrit elle-même
                Job::ExtensionCookies(new, changed) => {
                    // L'extension renvoie la session à chaque renouvellement : même session, rien
                    // à refaire (listes et chargements en route restent bons, aucune requête).
                    // Autre session, peut-être un autre compte : plus rien de l'ancien (cœurs,
                    // listes, réponses en route jetées par `forget_lists`), puis tout est redemandé.
                    if changed {
                        self.liked.clear();
                        self.like_changed.clear();
                        self.remote.clear_liked();
                    }
                    if new || changed || self.show_welcome {
                        self.on_account_connected();
                    }
                }
                Job::LoginFinished(ok) => {
                    self.login_running = false;
                    if ok && self.yt.has_cookies() {
                        self.on_account_connected();
                    } else if std::mem::take(&mut self.login_cancelled) {
                        // Fermée volontairement : pas de message
                    } else {
                        self.error = tr("Connexion non terminée. Si Google refuse la fenêtre intégrée, utilise la méthode manuelle (cookies.txt).").into();
                    }
                }
            }
        }
    }

    /// `startup` : au démarrage, la session est d'abord renouvelée en silence
    fn on_tools_ready(&mut self, t: tools::Tools, startup: bool) {
        self.tools = Some(t.clone());
        self.refresh_ytdlp_version();
        // Mise à jour de yt-dlp une fois par jour, en silence
        if self.cfg.last_tool_update != config::today() && self.tool_retry.is_none() {
            self.update_ytdlp();
        }
        // Et vérification d'une nouvelle version de l'appli
        if self.cfg.last_update_check != config::today() && self.update_retry.is_none() && self.demo.is_none() {
            self.check_update(false);
        }
        // Cœurs pleins dès le départ : on récupère la liste des titres likés
        if self.yt.has_cookies() {
            if startup && self.liked_loading {
                // Liste déjà demandée (ouverte avant la fin de la préparation) : le renouvellement
                // du lancement a lieu quand même
                std::thread::spawn(|| {
                    login::refresh(Instant::now(), "lancement de l'appli");
                });
            } else {
                self.load_liked(startup);
            }
        }
    }

    /// Ouvre la fenêtre de connexion Google (processus séparé)
    fn start_login(&mut self) {
        if self.login_running {
            return;
        }
        let Ok(id) = login::spawn(false) else {
            self.error = tr("Impossible d'ouvrir la fenêtre de connexion.").into();
            return;
        };
        self.login_running = true;
        self.login_cancelled = false;
        let tx = self.job_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Job::LoginFinished(login::wait(id, std::time::Duration::MAX) == Some(login::OK)));
        });
    }

    /// Déconnexion : efface cookies.txt et la session gardée par la fenêtre de connexion,
    /// pour que la prochaine connexion reparte d'une vraie page Google
    pub fn logout(&mut self) {
        if self.login_running {
            return;
        }
        login::erase_session();
        self.forget_lists();
        self.liked.clear();
        self.like_changed.clear();
        self.remote.clear_liked();
        config::log("Compte déconnecté par l'utilisateur");
        self.error = tr("Compte déconnecté.").into();
    }

    /// Ferme la fenêtre de connexion si elle est ouverte (« Plus tard »)
    fn cancel_login(&mut self) {
        if login::stop() {
            self.login_cancelled = true;
            config::log("Connexion annulée (fenêtre)");
        }
    }

    fn on_account_connected(&mut self) {
        self.yt.premium_retry();
        self.forget_lists();
        self.cfg.welcomed = true;
        self.cfg.save();
        self.show_welcome = false;
        self.error = tr("Compte connecté. Bonne écoute !").into();
        if let Some(t) = self.tools.clone() {
            self.on_tools_ready(t, false);
        }
        self.pending_liked = true; // ouvre « Titres likés » à l'image suivante

    }

    /// Cherche une nouvelle version sur GitHub (en arrière-plan)
    fn check_update(&mut self, manual: bool) {
        self.update_manual = manual;
        let tx = self.job_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Job::UpdateFound(update::check(VERSION)));
        });
    }

    /// Mini-lecteur : fenêtre indépendante, synchronisée avec le bouton et la touche M
    fn mini_window(&mut self, ctx: &egui::Context) {
        if self.mini_shown && !mini::OPEN.load(Ordering::Relaxed) {
            // Fermé depuis le mini-lecteur lui-même
            self.mini = false;
            self.mini_shown = false;
        }
        if self.mini != self.mini_shown {
            self.mini_shown = self.mini;
            mini::OPEN.store(self.mini, Ordering::Relaxed);
        }
        if mini::SHOW_MAIN.swap(false, Ordering::Relaxed) {
            if let Some(h) = self.hwnd {
                show_window(h, ctx);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if self.mini {
            let m = self.mini_state.clone();
            ctx.show_viewport_deferred(mini::id(), mini::Mini::builder(mini_icon()), move |ui, _| m.ui(ui));
        }
    }

    fn install_update(&mut self) {
        let Some(info) = self.update.clone() else { return };
        if self.updating {
            return;
        }
        self.updating = true;
        let tx = self.job_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Job::UpdateInstalled(update::install(&info)));
        });
    }

    fn refresh_ytdlp_version(&self) {
        if let Some(t) = self.tools.clone() {
            let tx = self.job_tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Job::YtdlpVersion(tools::ytdlp_version(&t).unwrap_or_default()));
            });
        }
    }

    fn update_ytdlp(&self) {
        if let Some(t) = self.tools.clone() {
            let tx = self.job_tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Job::ToolsUpdated(tools::update_ytdlp(&t)));
            });
        }
    }

    fn import_playlists(&mut self, ctx: &egui::Context) {
        if self.importing {
            return;
        }
        if !self.yt.has_cookies() {
            self.error = tr("Connecte ton compte pour importer tes playlists.").into();
            return;
        }
        self.importing = true;
        let (api, yt, tx, c) = (self.api.clone(), self.yt.clone(), self.job_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            // D'abord l'API de YT Music (fiable), sinon yt-dlp
            let r = api.library_playlists().or_else(|api_err| {
                yt.my_playlists()
                    .map(|items| {
                        items.into_iter().filter_map(|i| if let Item::Playlist { title, url, .. } = i { Some((title, url)) } else { None }).collect()
                    })
                    .map_err(|e| {
                        config::log(&format!("import des playlists : API « {api_err} », yt-dlp « {e} »"));
                        if expired_session(&e) || expired_session(&api_err) {
                            tr("ta connexion Google a expiré, reconnecte ton compte").to_string()
                        } else {
                            api_err
                        }
                    })
            });
            let _ = tx.send(Job::Imported(r));
            c.request_repaint();
        });
    }

    fn toggle_like(&mut self, t: &Track) {
        let on = !self.liked.contains(&t.id);
        if on { self.liked.insert(t.id.clone()); } else { self.liked.remove(&t.id); }
        self.like_changed.insert(t.id.clone(), Instant::now());
        self.remote.set_liked(&t.id, on);
        self.cache_like(&t.id, Some(t.clone()), on);
        let (api, tx, id) = (self.api.clone(), self.job_tx.clone(), t.id.clone());
        std::thread::spawn(move || {
            if let Err(e) = api.like(&id, on) {
                let _ = tx.send(Job::LikeFailed(id, on, e));
            }
        });
    }

    /// Nouvelle playlist (privée) sur le compte YouTube, éventuellement avec un premier titre
    pub fn create_playlist(&mut self, name: &str, first: Option<&Track>) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        if !self.yt.has_cookies() {
            self.error = tr("Connecte ton compte pour créer une playlist.").into();
            return;
        }
        let (api, tx) = (self.api.clone(), self.job_tx.clone());
        let ids: Vec<String> = first.map(|t| vec![t.id.clone()]).unwrap_or_default();
        let title = first.map(|t| t.title.clone());
        std::thread::spawn(move || {
            let r = api.create_playlist(&name, &ids).map(|id| (name, id));
            let _ = tx.send(Job::PlaylistCreated(r, title));
        });
    }

    fn add_to_playlist(&mut self, t: &Track, pl: &SavedPlaylist) {
        let Some(pid) = ytapi::playlist_id(&pl.url) else {
            self.error = format!("URL de « {} » sans identifiant de playlist.", pl.name);
            return;
        };
        // Visible tout de suite dans la liste gardée en mémoire, sans attendre YouTube
        if let Some((items, _)) = self.lists.get_mut(&Source::Playlist(pl.url.clone())) {
            if !items.iter().any(|i| matches!(i, Item::Track(x) if x.id == t.id)) {
                items.push(Item::Track(t.clone()));
            }
        }
        let (api, tx, id, title, name) = (self.api.clone(), self.job_tx.clone(), t.id.clone(), t.title.clone(), pl.name.clone());
        std::thread::spawn(move || {
            let r = api.add_to_playlist(&pid, &id).map(|_| trf("« {} » ajouté à « {} ».", &[&title, &name]) );
            let _ = tx.send(Job::Action(r));
        });
    }

    fn update_taskbar(&mut self) {
        let Some(h) = self.hwnd else { return };
        if !self.taskbar_tried {
            self.taskbar_tried = true;
            self.taskbar = win::Taskbar::new(h);
        }
        let Some(tb) = &self.taskbar else { return };
        let st = self.shared.lock().unwrap();
        let state = match (st.index, st.paused, st.dur > 0.0) {
            (Some(_), false, true) => 1,
            (Some(_), true, true) => 2,
            _ => 0,
        };
        let done = (st.pos * 1000.0 / st.dur.max(1.0)) as u64;
        drop(st);
        if (state, done) != self.taskbar_last {
            self.taskbar_last = (state, done);
            tb.set(state, done, 1000);
        }
    }

    fn tracks_of_results(&self) -> Vec<Track> {
        self.results.iter().filter_map(|i| if let Item::Track(t) = i { Some(t.clone()) } else { None }).collect()
    }
}

impl App {
    /// Mode démo (YTM_DEMO=1) : données factices pour vérifier l'interface sans réseau
    fn setup_demo(&mut self, ctx: &egui::Context) {
        let names = [
            ("Castaway", "Benassi Bros., Sandy Chambers", 366.0),
            ("Stressed Out", "twenty one pilots", 203.0),
            ("Smalltown Boy", "ONEIL, KANVISE, ERCODES", 166.0),
            ("Night in Paris (The Second Level Remix)", "Mike Demero, Aloe Blacc", 152.0),
            ("Car Keys (Ayla)", "Alok, Ava Max", 147.0),
            ("I Gotta Feeling", "The Black Eyed Peas", 290.0),
            ("Call on Me (Radio Mix)", "Eric Prydz", 172.0),
            ("Ma Meilleure Ennemie", "Stromae, Pomme", 148.0),
            ("Move", "Adam Port, Stryv, Keinemusik", 178.0),
            ("Your Love (9PM)", "ATB, Topic, A7S", 151.0),
        ];
        let tracks: Vec<Track> = names
            .iter()
            .enumerate()
            .map(|(i, (t, a, d))| Track { id: format!("demo{i:07}"), title: t.to_string(), artist: a.to_string(), duration: Some(*d) })
            .collect();
        self.results = tracks.iter().cloned().map(Item::Track).collect();
        self.results_title = "Musique 2026".into();
        self.source = Some(Source::Playlist("demo".into()));
        self.selected_nav = "Musique 2026".into();
        self.cfg.playlists.clear();
        self.view = match std::env::var("YTM_VIEW").as_deref() {
            Ok("list") => View::List,
            Ok("settings") => View::Settings,
            _ => View::Home,
        };
        if std::env::var("YTM_VIEW").as_deref() == Ok("search") {
            self.view = View::List;
            self.search = Some(views::SearchState { query: "daft punk".into(), tab: 0, cache: Default::default() });
        }
        if std::env::var("YTM_VIEW").as_deref() == Ok("palette") {
            self.palette = Some(views::Palette { query: "mus".into(), ..Default::default() });
            self.error = tr("Compte connecté. Bonne écoute !").into();
        }
        // Pochettes et compteurs factices ; la dernière n'a jamais été chargée (rond coloré)
        for (i, n) in ["Musique 2026", "TikTok Songs", "Techno à l'ancienne", "Phonk", "Lofi Fruits Music 2021", "Daily Music", "Chill"].into_iter().enumerate() {
            let covers = if i < 6 { (0..if i == 3 { 1 } else { 4 }).map(|k| format!("demo{:07}", (i * 3 + k) % 10)).collect() } else { Vec::new() };
            let count = [10, 48, 31, 1, 120, 64].get(i).copied();
            self.cfg.playlists.push(SavedPlaylist { name: n.into(), url: String::new(), covers, count });
        }
        self.liked.insert("demo0000000".into());
        // Écoutés récemment et paroles factices (texte inventé) pour les captures
        self.recent = tracks.iter().rev().cloned().collect();
        self.recent_at = Some(Instant::now() + std::time::Duration::from_secs(3600));
        self.lyrics = Some((
            "demo0000000".into(),
            Some(Ok(Some((
                "Les néons s'allument sur le port\nOn suit la ligne jusqu'au bord\nLe vent emporte nos refrains\nEt la nuit danse jusqu'au matin\n\nTourne, tourne, la ville s'éveille\nTourne, tourne, rien n'est pareil\nOn garde le rythme dans la peau\nPlus haut, toujours plus haut\n\nLes lumières glissent sur l'eau\nChaque battement repart à zéro\nOn ferme les yeux, on se laisse aller\nLa musique nous fait voler".into(),
                "Paroles fictives (mode démo)".into(),
            )))),
        ));
        let bpm: std::collections::HashMap<String, f32> = [128.0, 170.0, 124.0, 126.0, 128.0, 128.0, 126.0, 115.0, 122.0, 126.0]
            .iter()
            .enumerate()
            .filter(|(i, _)| [0, 1, 2, 3, 6].contains(i))
            .map(|(i, b)| (format!("demo{i:07}"), *b))
            .collect();
        self.demo = Some(Shared { queue: Arc::new(tracks), index: Some(0), pos: 128.0, dur: 366.0, preload: vec![2, 1, 0], bpm: Arc::new(bpm), sleep: std::env::var("YTM_SLEEP").ok().map(|_| 1380.0), ..Default::default() });
        // Le mini-lecteur lit l'état partagé : on lui donne aussi la démo
        if let Some(d) = &self.demo {
            *self.shared.lock().unwrap() = d.clone();
        }
        // Fond factice : taches roses / violettes floues
        let n = 48usize;
        let mut px = Vec::with_capacity(n * n * 4);
        for y in 0..n {
            for x in 0..n {
                let (fx, fy) = (x as f32 / n as f32, y as f32 / n as f32);
                let blob = |cx: f32, cy: f32, r: f32| (1.0 - ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() / r).max(0.0);
                let pink = blob(0.65, 0.45, 0.5);
                let blue = blob(0.2, 0.8, 0.6);
                let r = 40.0 + 215.0 * pink + 40.0 * blue;
                let g = 20.0 + 60.0 * pink + 60.0 * blue;
                let b = 60.0 + 120.0 * pink + 200.0 * blue;
                px.extend_from_slice(&[r.min(255.0) as u8, g.min(255.0) as u8, b.min(255.0) as u8, 255]);
            }
        }
        let tex = ctx.load_texture("demo-bg", egui::ColorImage::from_rgba_unmultiplied([n, n], &px), egui::TextureOptions::LINEAR);
        self.bg = Some(Background { id: "demo0000000".into(), tex });
        self.art_color = Some(ui_kit::vivid(230.0, 70.0, 150.0));
        self.cfg.color_mode = match std::env::var("YTM_COLORS").as_deref() {
            Ok("aurore") => config::ColorMode::Aurore,
            Ok("sobre") => config::ColorMode::Sobre,
            _ => config::ColorMode::Pochette,
        };
        self.bg_since = Instant::now() - std::time::Duration::from_secs(5);
    }
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        (self.cfg.crossfade_secs, self.cfg.volume) = self.remote.levels();
        self.cfg.save();
        let (done_tx, done_rx) = channel();
        let _ = self.tx.send(Cmd::Quit(done_tx));
        let _ = done_rx.recv_timeout(std::time::Duration::from_millis(800));
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Menu ouvert ou clic en cours : les listes ne bougent pas sous la souris, les réponses attendent
        let clicking = ctx.input(|i| (i.pointer.any_down() || i.pointer.any_pressed() || i.pointer.any_released()) && i.viewport().minimized != Some(true));
        if !HIDDEN.load(Ordering::Relaxed) && ctx.input(|i| i.viewport().minimized != Some(true)) && (clicking || egui::Popup::is_any_open(ctx)) {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        } else {
            self.poll_jobs();
        }
        if let Some(m) = self.yt.offline.take_message() {
            self.error = m;
        }
        // Mise à jour en échec (yt-dlp, appli) : nouvel essai, espacé
        let now = Instant::now();
        if self.tool_retry.is_some_and(|t| now >= t) {
            self.tool_retry = None;
            self.update_ytdlp();
        }
        if self.update_retry.is_some_and(|t| now >= t) {
            self.update_retry = None;
            self.check_update(false);
        }
        self.remote.sync(&self.cfg.playlists, self.cfg.crossfade_secs, self.cfg.volume);
        if std::mem::take(&mut self.hide_on_start) && self._tray.is_some() {
            if let Some(h) = self.hwnd {
                hide_window(h);
            }
        }
        self.update_taskbar();
        // La croix : quitte l'appli, sauf si on a choisi de la garder dans la zone de notification
        if ctx.input(|i| i.viewport().close_requested()) && self.cfg.close_to_tray_v2 && self._tray.is_some() {
            if let Some(h) = self.hwnd {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                hide_window(h);
            }
        }
        // Réduire : barre des tâches (normal) ou zone de notification, au choix
        if self.cfg.minimize_to_tray && self._tray.is_some() && !HIDDEN.load(Ordering::Relaxed) && ctx.input(|i| i.viewport().minimized == Some(true)) {
            if let Some(h) = self.hwnd {
                hide_window(h);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.thumbs.begin_frame(&ctx);
        if std::mem::take(&mut self.pending_liked) {
            self.open_liked(&ctx);
        }
        let st = match &self.demo {
            Some(d) => d.clone(),
            None => self.shared.lock().unwrap().clone(),
        };
        let playing = st.index.and_then(|i| st.queue.get(i)).cloned();
        self.bpm = st.bpm.clone();
        if self.demo.is_none() {
            self.update_ambiance(playing.as_ref());
        }
        self.draw(ui, &st, playing.as_ref());
        if self.show_welcome && self.splash.is_none() {
            if std::mem::take(&mut self.auto_login) {
                // Une seule fois : on note que l'accueil a été vu
                self.cfg.welcomed = true;
                self.cfg.save();
                self.start_login();
            }
            self.welcome_window(&ctx);
        }
        self.shortcuts(&ctx);
        self.mini_window(&ctx);
        self.create_playlist_window(&ctx);
        if let Some(sp) = &mut self.splash {
            if !sp.show(&ctx) {
                self.splash = None;
            }
        }
        if ctx.input(|i| i.pointer.any_released()) {
            self.cfg.save();
        }
    }
}

fn build_tray(tx: Sender<Cmd>, hwnd: Option<isize>, ctx: egui::Context) -> Option<TrayIcon> {
    let show = MenuItem::new(tr("Afficher"), true, None);
    let toggle = MenuItem::new(tr("Lecture / Pause"), true, None);
    let next = MenuItem::new(tr("Suivant"), true, None);
    let quit = MenuItem::new(tr("Quitter"), true, None);
    let menu = Menu::new();
    menu.append_items(&[&show, &toggle, &next, &PredefinedMenuItem::separator(), &quit]).ok()?;

    let icon = tray_icon::Icon::from_rgba(icon_rgba(32), 32, 32).ok()?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("EncoreTube")
        .with_icon(icon)
        .with_menu_on_left_click(false)
        .build()
        .ok()?;

    let (show_id, toggle_id, next_id, quit_id) = (show.id().clone(), toggle.id().clone(), next.id().clone(), quit.id().clone());
    let tx = Mutex::new(tx);
    let ctx2 = ctx.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        if e.id == show_id {
            if let Some(h) = hwnd {
                show_window(h, &ctx2);
            }
        } else if e.id == toggle_id {
            let _ = tx.lock().unwrap().send(Cmd::TogglePause);
        } else if e.id == next_id {
            let _ = tx.lock().unwrap().send(Cmd::Next);
        } else if e.id == quit_id {
            // Le lecteur sauvegarde la file et la position avant de quitter
            let (done_tx, done_rx) = channel();
            let _ = tx.lock().unwrap().send(Cmd::Quit(done_tx));
            let _ = done_rx.recv_timeout(std::time::Duration::from_millis(800));
            std::process::exit(0);
        }
    })));
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            if let Some(h) = hwnd {
                show_window(h, &ctx);
            }
        }
    }));
    Some(tray)
}

fn fmt_time(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn shuffle<T>(v: &mut [T]) {
    let mut x = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(42) | 1;
    for i in (1..v.len()).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.swap(i, (x % (i as u64 + 1)) as usize);
    }
}

/// Clé d'une liste téléchargeable (playlists, albums, titres likés)
fn offline_key(source: &Source) -> Option<&str> {
    match source {
        Source::Liked => Some(offline::LIKED),
        Source::Playlist(url) if !url.is_empty() => Some(url),
        _ => None,
    }
}

/// Erreur de YouTube indiquant une session Google refusée ou expirée
fn expired_session(e: &str) -> bool {
    e.contains("401") || e.contains("Unauthorized") || e.contains("refuse la connexion") || e.contains("Sign in to confirm")
}

/// Message d'échec d'ouverture de playlist (le détail va dans le journal)
fn playlist_error(id: &str, ytdlp_err: &str, api_err: Option<&str>) -> String {
    config::log(&format!("playlist {id} : yt-dlp « {ytdlp_err} », API « {} »", api_err.unwrap_or("non essayée")));
    if expired_session(ytdlp_err) || api_err.is_some_and(expired_session) {
        tr("ta connexion Google a expiré, reconnecte ton compte").to_string()
    } else if ytdlp_err.contains("does not exist") && api_err.is_none() {
        // Sans compte, une playlist privée paraît « inexistante »
        tr("Playlist introuvable : si elle est privée, connecte ton compte pour l'ouvrir.").to_string()
    } else {
        trf("Playlist introuvable : elle a peut-être été supprimée ou rendue privée par son auteur ({}).", &[api_err.unwrap_or(ytdlp_err)])
    }
}

/// Titres d'une playlist, d'un album ou d'un artiste
fn playlist_items(api: &ytapi::YtApi, yt: &ytdlp::Ytdlp, url: &str) -> Result<Vec<Item>, String> {
    // Album / artiste trouvés via l'API : on récupère d'abord leur playlist
    let url = match url.strip_prefix("ytm:").and_then(|r| r.split_once(':')) {
        Some((kind, id)) => api.resolve(kind, id)?,
        None => url.to_string(),
    };
    let Some(id) = ytapi::playlist_id(&url) else { return yt.list(&url, 1000) };
    // `list_quiet` : `playlist_error` écrit la seule ligne du journal pour cet échec
    // Compte connecté : l'API de YT Music d'abord, comme le site (playlists privées,
    // titres likés, identifiants récents). Les mix « RD… » restent pour yt-dlp.
    if !yt.has_cookies() || id.starts_with("RD") {
        return yt.list_quiet(&url, 1000).map_err(|e| playlist_error(&id, &e, None));
    }
    match api.playlist_tracks(&id, 1000) {
        Ok(items) => Ok(items),
        Err(api_err) => yt.list_quiet(&url, 1000).map_err(|e| playlist_error(&id, &e, Some(&api_err))),
    }
}

/// Titres d'un artiste : on cherche son profil YouTube Music puis on liste ses titres
fn artist_tracks(api: &ytapi::YtApi, yt: &ytdlp::Ytdlp, name: &str) -> Result<Vec<Item>, String> {
    let url = api
        .search(name, "artists")?
        .into_iter()
        .find_map(|i| match i {
            Item::Playlist { url, .. } if url.starts_with("ytm:artist:") => Some(url),
            _ => None,
        })
        .ok_or_else(|| tr("Artiste introuvable.").to_string())?;
    let list = api.resolve("artist", url.trim_start_matches("ytm:artist:"))?;
    yt.list(&list, 200)
}

/// Titres likés : l'API de YT Music d'abord (comme le site), yt-dlp en secours
fn liked_tracks(api: &ytapi::YtApi, yt: &ytdlp::Ytdlp) -> Result<Vec<Item>, String> {
    api.playlist_tracks("LM", 2000).or_else(|api_err| {
        yt.liked().map_err(|e| {
            config::log(&format!("titres likés : API « {api_err} », yt-dlp « {e} »"));
            if expired_session(&e) || expired_session(&api_err) { tr("ta connexion Google a expiré, reconnecte ton compte").to_string() } else { e }
        })
    })
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn jaime_pendant_le_chargement() {
        use crate::{keep_recent_likes, Item, Track};
        let t = |id: &str| Item::Track(Track { id: id.into(), title: id.into(), artist: String::new(), duration: None });
        let ids = |v: &[Item]| v.iter().map(|i| if let Item::Track(t) = i { t.id.clone() } else { String::new() }).collect::<Vec<_>>();
        // Reçue de YouTube sans le titre liké entre-temps, et avec celui retiré entre-temps
        let mut items = vec![t("a"), t("retire")];
        let old = [t("nouveau"), t("a"), t("retire")];
        assert!(keep_recent_likes(&mut items, &old, [("nouveau", true), ("retire", false), ("a", true)].into_iter()));
        assert_eq!(ids(&items), ["nouveau", "a"]);
        // Titre liké introuvable en mémoire : liste incomplète, à redemander
        assert!(!keep_recent_likes(&mut items, &[], [("inconnu", true)].into_iter()));
        assert_eq!(ids(&items), ["nouveau", "a"]);
    }

    #[test]
    fn fraicheur_des_listes() {
        let now = std::time::Instant::now();
        let ago = |s| now.checked_sub(std::time::Duration::from_secs(s));
        assert!(crate::is_fresh(Some(now), now));
        assert!(ago(119).is_none_or(|t| crate::is_fresh(Some(t), now)));
        assert!(ago(121).is_none_or(|t| !crate::is_fresh(Some(t), now)));
        // Jamais chargée, ou à revérifier (ajout refusé, j'aime en échec)
        assert!(!crate::is_fresh(None, now));
    }

    #[test]
    fn startup_approved_first_byte() {
        let line = |v: &str| format!("\nHKEY_CURRENT_USER\\Software\n    YTM Lite    REG_BINARY    {v}\n");
        assert!(crate::win::startup_disabled(&line("0300000011223344")));
        assert!(!crate::win::startup_disabled(&line("020000000000")));
        assert!(!crate::win::startup_disabled(""));
    }
}
