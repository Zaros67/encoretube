//! Lecteur audio : file d'attente, préchargement, fondu enchaîné à puissance constante,
//! touches multimédia Windows (SMTC) et Discord Rich Presence.

use crate::i18n::tr;
use crate::analysis::{self, Analysis};
use crate::config::EndMode;
use crate::ytdlp::{Item, Track, Ytdlp};
use discord_rich_presence::{activity, DiscordIpc, DiscordIpcClient};
use rodio::{Decoder, MixerDeviceSink, Player, Source};
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig};
use std::collections::{HashMap, HashSet};
use std::f32::consts::FRAC_PI_2;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Nombre de titres suivants téléchargés à l'avance (skip instantané)
const PRELOAD: usize = 3;

/// Fondu utilisé quand on change de titre à la main
const MANUAL_FADE: f64 = 0.6;

pub enum Cmd {
    /// Remplace la file et lance l'index donné
    PlayList(Vec<Track>, usize),
    Enqueue(Track),
    JumpTo(usize),
    /// Insère un titre juste après celui en cours
    PlayNext(Track),
    /// Déplace un titre de la file (de, vers)
    Move(usize, usize),
    RemoveAt(usize),
    TogglePause,
    Play,
    Pause,
    Next,
    Prev,
    Seek(f64),
    SetVolume(f32),
    SetCrossfade(f32),
    SetRatio(bool),
    /// Sauvegarde la position puis répond (avant de quitter l'appli)
    Quit(Sender<()>),
    SetTrim(bool),
    /// Taille du cache audio persistant (Mo, 0 = temporaire)
    SetCacheSize(u32),
    SetNotify(bool),
    /// Lecture pendant le téléchargement
    SetStream(bool),
    /// Préchargement de 3 titres (sinon seulement le suivant, peu avant la fin)
    SetPreload(bool),
    SetAutomix(Automix),
    /// La file vient du bouton Aléatoire (l'aléatoire intelligent peut la réordonner)
    SetShuffled(bool),
    /// Radio à partir de ce titre : il est joué, puis YouTube enchaîne des titres du même style
    Radio(Track),
    /// Minuteur de mise en veille : minutes (0 = fin du titre en cours), None = désactivé
    Sleep(Option<u32>),
    /// Vide le cache audio (sauf le titre en cours et ceux préchargés)
    ClearCache,
    /// Nouvel ID Discord (vide = désactivé), appliqué tout de suite
    SetDiscord(String),
    SetNormalize(bool),
    SetEndMode(EndMode),
}

#[derive(Default, Clone)]
pub struct Shared {
    pub queue: Arc<Vec<Track>>,
    pub index: Option<usize>,
    pub pos: f64,
    pub dur: f64,
    pub paused: bool,
    pub loading: bool,
    pub status: String,
    /// État des titres suivants : 0 = en attente, 1 = téléchargement, 2 = prêt
    pub preload: Vec<u8>,
    /// Tempo des titres déjà analysés (identifiant → BPM)
    pub bpm: Arc<HashMap<String, f32>>,
    /// Minuteur : secondes restantes, ou Some(-1) pour « fin du titre »
    pub sleep: Option<f64>,
}

pub struct Settings {
    pub volume: f32,
    pub ratio_volume: bool,
    pub trim_silence: bool,
    pub normalize: bool,
    /// File, index et position à restaurer (en pause) au lancement
    pub resume: Option<(Vec<Track>, usize, f64)>,
    pub crossfade: f32,
    pub end_mode: EndMode,
    pub discord_id: String,
    pub cache_mb: u32,
    pub notify: bool,
    pub stream: bool,
    pub preload_ahead: bool,
    pub automix: Automix,
    /// API YouTube Music (recherche d'une autre version des titres bloqués)
    pub api: Arc<crate::ytapi::YtApi>,
    pub hwnd: Option<isize>,
}

/// Commande qui agit sur la file ou la lecture (le reste : réglages, minuteur, cache)
fn is_playback(c: &Cmd) -> bool {
    use Cmd::*;
    matches!(
        c,
        PlayList(..) | Radio(_) | Enqueue(_) | PlayNext(_) | JumpTo(_) | Move(..) | RemoveAt(_) | TogglePause | Play | Pause | Next | Prev | Seek(_) | SetShuffled(_)
    )
}

pub fn spawn(ytdlp: Arc<Ytdlp>, settings: Settings, repaint: impl Fn() + Send + 'static) -> (Sender<Cmd>, Arc<Mutex<Shared>>) {
    let (tx, rx) = channel();
    let shared = Arc::new(Mutex::new(Shared::default()));
    let (sh, tx2) = (shared.clone(), tx.clone());
    std::thread::Builder::new()
        .name("player".into())
        .spawn(move || {
            // Commandes reçues avant que la sortie audio soit prête : rejouées ensuite
            let mut waiting = Vec::new();
            let mut warned = false;
            let sink = loop {
                match rodio::DeviceSinkBuilder::open_default_sink() {
                    Ok(s) => break s,
                    Err(e) if !warned => {
                        warned = true;
                        crate::config::log(&format!("Pas de sortie audio, nouvel essai toutes les 2 s : {e}"));
                        sh.lock().unwrap().status = crate::i18n::trf("Pas de sortie audio : {}", &[&e.to_string()]);
                        repaint();
                    }
                    Err(_) => {}
                }
                let retry = Instant::now() + Duration::from_secs(2);
                loop {
                    match rx.recv_timeout(retry.saturating_duration_since(Instant::now())) {
                        // Rien n'a été joué : state.json est déjà à jour
                        Ok(Cmd::Quit(done)) => {
                            let _ = done.send(());
                        }
                        Ok(cmd) => {
                            // Nouvelle file : les demandes de lecture d'avant ne comptent plus (un seul téléchargement)
                            if matches!(cmd, Cmd::PlayList(..) | Cmd::Radio(_)) {
                                waiting.retain(|c| !is_playback(c));
                            }
                            waiting.push(cmd);
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                        Err(_) => return,
                    }
                }
            };
            // Nouvelle file demandée pendant l'attente : elle remplace la reprise (position, pause)
            let replaced = waiting.iter().any(|c| matches!(c, Cmd::PlayList(..) | Cmd::Radio(_)));
            let resume = settings.resume.clone().filter(|_| !replaced);
            let mut engine = Engine::new(sink, ytdlp, settings, sh, tx2, Box::new(repaint));
            engine.run(rx, resume, waiting);
        })
        .expect("thread lecteur");
    (tx, shared)
}

struct Deck {
    player: Player,
    track: Track,
    dur: f64,
    /// Fin réelle du son (silence de fin coupé)
    end: f64,
    /// Gain d'égalisation du volume propre à ce titre
    gain: f32,
    /// Analyse (tempo, temps…)
    an: Analysis,
    /// Filtres de transition de ce titre
    fx: Arc<crate::fx::FxCtrl>,
    /// Vitesse de lecture (≠ 1 pendant un enchaînement calé, puis revient à 1)
    speed: f32,
}

struct Fade {
    player: Player,
    start: Instant,
    len: f64,
    id: String,
    gain: f32,
    fx: Arc<crate::fx::FxCtrl>,
    style: u8,
}

/// Réglages de l'Automix
#[derive(Clone, Copy, Debug)]
pub struct Automix {
    /// Caler les temps des deux titres pendant le fondu
    pub sync: bool,
    /// Style de transition : 0 = fondu, 1 = mélange (échange des basses), 2 = montée
    pub style: u8,
    /// En aléatoire, choisir parmi les titres préparés celui dont le tempo colle le mieux
    pub smart_shuffle: bool,
}

/// Durée du fondu de sortie du minuteur de mise en veille (s)
const SLEEP_FADE: f32 = 10.0;

/// Écart de tempo maximal pour caler les temps (la vitesse du titre entrant est ajustée)
const MAX_TEMPO_GAP: f32 = 0.06;

/// Rapport de tempo ramené près de 1 (un titre à 70 BPM se cale sur un titre à 140)
fn tempo_ratio(out_bpm: f32, in_bpm: f32) -> f32 {
    let mut r = out_bpm / in_bpm;
    while r > 1.41 {
        r /= 2.0;
    }
    while r < 0.707 {
        r *= 2.0;
    }
    r
}

/// Réponse de yt-dlp sans fichier audio m4a : direct, ou titre normal sans format lisible
const NO_FORMAT: &str = "Requested format is not available";

/// Radio en direct : pas de format audio, et pas de durée connue
fn is_live(e: &str, duration: Option<f64>) -> bool {
    duration.is_none() && e.contains(NO_FORMAT)
}

/// Titre retiré, bloqué ou sans format lisible : une autre version peut le remplacer (pas un direct)
fn is_blocked(e: &str, duration: Option<f64>) -> bool {
    !is_live(e, duration) && (e.contains("unavailable") || e.contains("not available"))
}

enum Event {
    Downloaded(String, Result<(PathBuf, Analysis), String>),
    Radio(String, Result<Vec<Item>, String>),
}

struct Engine {
    sink: MixerDeviceSink,
    yt: Arc<Ytdlp>,
    shared: Arc<Mutex<Shared>>,
    repaint: Box<dyn Fn() + Send>,
    ev_tx: Sender<Event>,
    ev_rx: Receiver<Event>,

    queue: Vec<Track>,
    index: Option<usize>,
    current: Option<Deck>,
    fade_in: Option<(Instant, f64)>,
    /// Style de la transition en cours (titre entrant)
    fade_style: u8,
    /// Prochaine transition automatique : style, position de départ dans le titre entrant, vitesse
    next_mix: Option<(u8, Option<f64>, f32)>,
    automix: Automix,
    shuffled: bool,
    /// Aléatoire intelligent déjà appliqué pour ce titre
    smart_done: Option<usize>,
    bpm: HashMap<String, f32>,
    bpm_dirty: bool,
    /// Minuteur de mise en veille : échéance (None = à la fin du titre en cours)
    sleep: Option<Option<Instant>>,
    /// Fondu de sortie du minuteur en cours (début)
    sleep_fade: Option<Instant>,
    fading_out: Vec<Fade>,
    ready: HashMap<String, (PathBuf, Analysis)>,
    pending: HashSet<String>,
    want_play: Option<(usize, f64)>,
    paused: bool,
    radio_loading: bool,
    status: String,
    status_at: Instant,
    last_sig: u64,
    queue_dirty: bool,

    volume: f32,
    ratio_volume: bool,
    trim_silence: bool,
    cache_mb: u32,
    notify: bool,
    hwnd: Option<isize>,
    api: Arc<crate::ytapi::YtApi>,
    stream: bool,
    preload_ahead: bool,
    /// Téléchargements en cours : drapeau « terminé » partagé avec la lecture en flux
    dl_done: HashMap<String, Arc<std::sync::atomic::AtomicBool>>,
    /// Titre en cours lu pendant son téléchargement
    streaming: bool,
    normalize: bool,
    resume_seek: Option<f64>,
    start_paused: bool,
    last_save: Instant,
    /// Empreinte du dernier state.json écrit (rien à réécrire si elle n'a pas changé)
    saved_sig: u64,
    /// Sortie audio utilisée (pour suivre la sortie par défaut de Windows)
    sink_id: String,
    last_dev_check: Instant,
    crossfade: f32,
    end_mode: EndMode,

    media: Option<MediaControls>,
    discord: Option<DiscordIpcClient>,
    discord_id: String,
    discord_retry: Option<Instant>,
}

impl Engine {
    fn new(
        sink: MixerDeviceSink,
        yt: Arc<Ytdlp>,
        s: Settings,
        shared: Arc<Mutex<Shared>>,
        cmd_tx: Sender<Cmd>,
        repaint: Box<dyn Fn() + Send>,
    ) -> Self {
        let cached = if s.cache_mb > 0 { cached_bpm(yt.cache_dir()) } else { HashMap::new() };
        let (ev_tx, ev_rx) = channel();
        let media = create_media_controls(s.hwnd, cmd_tx);
        Self {
            sink,
            yt,
            shared,
            repaint,
            ev_tx,
            ev_rx,
            queue: Vec::new(),
            index: None,
            current: None,
            fade_in: None,
            fade_style: 0,
            next_mix: None,
            automix: s.automix,
            shuffled: false,
            smart_done: None,
            bpm: cached,
            bpm_dirty: true,
            sleep: None,
            sleep_fade: None,
            fading_out: Vec::new(),
            ready: HashMap::new(),
            pending: HashSet::new(),
            want_play: None,
            paused: false,
            radio_loading: false,
            status: String::new(),
            status_at: Instant::now(),
            last_sig: 0,
            queue_dirty: true,
            volume: s.volume,
            ratio_volume: s.ratio_volume,
            trim_silence: s.trim_silence,
            cache_mb: s.cache_mb,
            notify: s.notify,
            hwnd: s.hwnd,
            api: s.api.clone(),
            stream: s.stream,
            preload_ahead: s.preload_ahead,
            dl_done: HashMap::new(),
            streaming: false,
            normalize: s.normalize,
            resume_seek: None,
            start_paused: false,
            last_save: Instant::now(),
            saved_sig: 0,
            sink_id: default_device_id(),
            last_dev_check: Instant::now(),
            crossfade: s.crossfade,
            end_mode: s.end_mode,
            media,
            discord: None,
            discord_id: s.discord_id,
            discord_retry: None,
        }
    }

    fn run(&mut self, rx: Receiver<Cmd>, resume: Option<(Vec<Track>, usize, f64)>, waiting: Vec<Cmd>) {
        if let Some((q, i, pos)) = resume {
            if i < q.len() {
                self.queue = q;
                self.queue_dirty = true;
                self.resume_seek = Some(pos);
                self.start_paused = true;
                self.request(i, 0.0);
            }
        }
        for cmd in waiting {
            self.handle(cmd);
        }
        loop {
            match rx.recv_timeout(Duration::from_millis(40)) {
                Ok(cmd) => self.handle(cmd),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return,
            }
            while let Ok(cmd) = rx.try_recv() {
                self.handle(cmd);
            }
            while let Ok(ev) = self.ev_rx.try_recv() {
                self.on_event(ev);
            }
            self.tick();
            self.publish();
            if self.last_save.elapsed() > Duration::from_secs(10) {
                self.save_state();
            }
            // Casque branché / débranché, sortie changée dans Windows : on suit
            if self.last_dev_check.elapsed() > Duration::from_secs(2) {
                self.last_dev_check = Instant::now();
                let id = default_device_id();
                if !id.is_empty() && id != self.sink_id {
                    self.switch_output(id);
                }
            }
        }
    }

    /// Bascule sur la nouvelle sortie par défaut sans perdre la position du titre
    fn switch_output(&mut self, id: String) {
        let sink = match rodio::DeviceSinkBuilder::open_default_sink() {
            Ok(s) => s,
            Err(e) => {
                crate::config::log(&format!("Nouvelle sortie audio inutilisable : {e}"));
                return;
            }
        };
        crate::config::log("Sortie audio changée : bascule");
        for f in self.fading_out.drain(..) {
            f.player.stop();
        }
        if let Some(d) = self.current.take() {
            let pos = Duration::from_secs_f64(d.fx.pos());
            let path = self.ready.get(&d.track.id).map(|(p, _)| p.clone());
            d.player.stop();
            let source = path.and_then(|p| std::fs::File::open(p).ok()).and_then(|f| Decoder::try_from(f).ok());
            if let Some(source) = source {
                let player = Player::connect_new(sink.mixer());
                player.set_volume(self.gain() * d.gain);
                player.append(crate::fx::FxSource::new(source, d.fx.clone()));
                d.fx.reset();
                d.fx.set_rate(d.speed);
                let _ = player.try_seek(pos);
                if self.paused {
                    player.pause();
                }
                self.fade_in = None;
                self.current = Some(Deck { player, ..d });
            }
        }
        self.sink = sink;
        self.sink_id = id;
    }

    fn player_empty(&self) -> bool {
        self.current.as_ref().map(|d| d.player.empty()).unwrap_or(true)
    }

    /// Volume réellement appliqué : courbe progressive si « ratio volume » est actif
    fn gain(&self) -> f32 {
        let g = if self.ratio_volume { self.volume * self.volume } else { self.volume };
        g * self.sleep_factor()
    }

    /// Minuteur : le son baisse doucement pendant SLEEP_FADE secondes avant la pause
    fn sleep_factor(&self) -> f32 {
        match self.sleep_fade {
            Some(t) => (1.0 - t.elapsed().as_secs_f32() / SLEEP_FADE).clamp(0.0, 1.0),
            None => 1.0,
        }
    }

    fn apply_volume(&self) {
        if self.fade_in.is_none() {
            if let Some(d) = &self.current {
                d.player.set_volume(self.gain() * d.gain);
            }
        }
    }

    /// Sauvegarde file + position pour reprendre au prochain lancement
    fn save_state(&mut self) {
        self.last_save = Instant::now();
        let Some(i) = self.index else { return };
        let pos = self.current.as_ref().map(|d| d.fx.pos()).unwrap_or(0.0);
        let state = SavedState { queue: self.queue.clone(), index: i, pos };
        if let Ok(s) = serde_json::to_string(&state) {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            s.hash(&mut h);
            let sig = h.finish();
            if sig != self.saved_sig && crate::config::write_atomic(&state_path(), &s) {
                self.saved_sig = sig;
            }
        }
    }

    // ---------- Commandes ----------

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::PlayList(tracks, i) => {
                self.queue = tracks;
                self.shuffled = false;
                self.smart_done = None;
                self.queue_dirty = true;
                self.radio_loading = false;
                self.request(i, MANUAL_FADE);
            }
            Cmd::Enqueue(t) => {
                self.queue.push(t);
                self.queue_dirty = true;
                if self.current.is_none() && self.want_play.is_none() {
                    self.request(self.queue.len() - 1, 0.0);
                }
            }
            Cmd::JumpTo(i) => self.request(i, MANUAL_FADE),
            Cmd::PlayNext(t) => {
                let at = self.index.map(|i| i + 1).unwrap_or(0).min(self.queue.len());
                self.queue.insert(at, t);
                self.queue_dirty = true;
                if self.current.is_none() && self.want_play.is_none() {
                    self.request(at, 0.0);
                }
            }
            Cmd::Move(from, to) => {
                let len = self.queue.len();
                if from < len && to < len && from != to {
                    let t = self.queue.remove(from);
                    self.queue.insert(to, t);
                    // Le titre en cours garde sa place dans la lecture
                    if let Some(cur) = self.index {
                        self.index = Some(if cur == from {
                            to
                        } else if from < cur && to >= cur {
                            cur - 1
                        } else if from > cur && to <= cur {
                            cur + 1
                        } else {
                            cur
                        });
                    }
                    self.queue_dirty = true;
                }
            }
            Cmd::RemoveAt(i) => {
                if i < self.queue.len() && Some(i) != self.index {
                    self.queue.remove(i);
                    self.queue_dirty = true;
                    if let Some(cur) = self.index {
                        if i < cur {
                            self.index = Some(cur - 1);
                        }
                    }
                }
            }
            Cmd::TogglePause => {
                if self.paused { self.resume() } else { self.pause() }
            }
            Cmd::Play => self.resume(),
            Cmd::Pause => self.pause(),
            Cmd::Next => {
                if let Some(i) = self.index {
                    if i + 1 < self.queue.len() {
                        self.request(i + 1, MANUAL_FADE);
                    } else if self.end_mode == EndMode::Loop {
                        self.request(0, MANUAL_FADE);
                    }
                }
            }
            Cmd::Prev => {
                let pos = self.current.as_ref().map(|d| d.fx.pos()).unwrap_or(0.0);
                match self.index {
                    Some(i) if pos < 3.0 && i > 0 => self.request(i - 1, MANUAL_FADE),
                    _ => self.seek(0.0),
                }
            }
            Cmd::Seek(s) => self.seek(s),
            Cmd::SetVolume(v) => {
                self.volume = v.clamp(0.0, 1.0);
                if self.fade_in.is_none() {
                    if let Some(d) = &self.current {
                        d.player.set_volume(self.gain() * d.gain);
                    }
                }
            }
            Cmd::SetCrossfade(c) => self.crossfade = c.max(0.0),
            Cmd::Quit(done) => {
                self.save_state();
                let _ = done.send(());
            }
            Cmd::SetTrim(b) => self.trim_silence = b,
            Cmd::SetNotify(b) => self.notify = b,
            Cmd::SetStream(b) => self.stream = b,
            Cmd::SetPreload(b) => self.preload_ahead = b,
            Cmd::SetAutomix(a) => self.automix = a,
            Cmd::SetShuffled(b) => self.shuffled = b,
            Cmd::Radio(t) => {
                let seed = t.id.clone();
                self.queue = vec![t];
                self.queue_dirty = true;
                self.shuffled = false;
                self.smart_done = None;
                self.request(0, MANUAL_FADE);
                // Les titres de la radio arrivent pendant que le premier démarre
                if !self.radio_loading && self.yt.cooldown_left().is_none() {
                    self.radio_loading = true;
                    let (yt, tx) = (self.yt.clone(), self.ev_tx.clone());
                    std::thread::spawn(move || {
                        let r = yt.radio(&seed);
                        let _ = tx.send(Event::Radio(seed, r));
                    });
                }
            }
            Cmd::Sleep(m) => {
                self.sleep = m.map(|m| (m > 0).then(|| Instant::now() + Duration::from_secs(m as u64 * 60)));
                if self.sleep_fade.take().is_some() {
                    self.apply_volume();
                }
            }
            Cmd::SetCacheSize(mb) => {
                self.cache_mb = mb;
                self.trim_disk_cache();
            }
            Cmd::ClearCache => {
                let keep = self.keep_ids();
                crate::audio_cache::trim(self.yt.cache_dir(), 0, &keep);
                self.ready.retain(|id, _| keep.contains(id));
            }
            Cmd::SetDiscord(id) => {
                if let Some(mut c) = self.discord.take() {
                    let _ = c.clear_activity();
                    let _ = c.close();
                }
                self.discord_id = id;
                self.discord_retry = None;
                self.update_integrations(true);
            }
            Cmd::SetNormalize(b) => {
                self.normalize = b;
                // Applique tout de suite au titre en cours
                if let Some(d) = &mut self.current {
                    let g = if b { self.ready.get(&d.track.id).map(|(_, a)| a.gain).unwrap_or(1.0) } else { 1.0 };
                    d.gain = g;
                }
                self.handle(Cmd::SetVolume(self.volume));
            }
            Cmd::SetRatio(r) => {
                self.ratio_volume = r;
                self.handle(Cmd::SetVolume(self.volume));
            }
            Cmd::SetEndMode(m) => self.end_mode = m,
        }
    }

    fn request(&mut self, i: usize, fade: f64) {
        if i >= self.queue.len() {
            return;
        }
        self.want_play = Some((i, fade));
        let id = self.queue[i].id.clone();
        self.ensure_download(&id);
    }

    fn pause(&mut self) {
        self.paused = true;
        // Termine les fondus en cours pour ne pas reprendre au milieu d'un fondu figé
        for f in self.fading_out.drain(..) {
            f.player.stop();
        }
        if self.fade_in.take().is_some() {
            if let Some(d) = &self.current {
                d.player.set_volume(self.gain() * d.gain);
            }
        }
        if let Some(d) = &self.current {
            d.player.pause();
        }
        for f in &self.fading_out {
            f.player.pause();
        }
        self.update_integrations(false);
    }

    fn resume(&mut self) {
        self.paused = false;
        self.start_paused = false;
        if let Some(d) = &self.current {
            d.player.play();
        }
        for f in &self.fading_out {
            f.player.play();
        }
        self.update_integrations(false);
    }

    fn seek(&mut self, secs: f64) {
        if let Some(d) = &self.current {
            let _ = d.player.try_seek(Duration::from_secs_f64(secs.max(0.0)));
        }
        self.update_integrations(false);
    }

    // ---------- Téléchargements ----------

    fn ensure_download(&mut self, id: &str) {
        if !self.yt.is_ready() || self.yt.cooldown_left().is_some() || self.ready.contains_key(id) || self.pending.contains(id) {
            return;
        }
        self.pending.insert(id.to_string());
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.dl_done.insert(id.to_string(), done.clone());
        let meta = self.queue.iter().find(|t| t.id == id).map(|t| (t.title.clone(), t.artist.clone(), t.duration));
        let (yt, tx, id, api) = (self.yt.clone(), self.ev_tx.clone(), id.to_string(), self.api.clone());
        std::thread::spawn(move || {
            // Titre déjà connu comme bloqué : directement sa version de remplacement
            let mut r = match yt.known_alternative(&id) {
                Some(alt) => yt.download_as(&id, &alt),
                None => yt.download(&id),
            };
            // Version bloquée : on cherche la même version du même artiste sur YouTube Music
            if let (Err(e), Some((title, artist, duration))) = (&r, &meta) {
                if is_blocked(e, *duration) {
                    crate::config::log(&format!("{id} indisponible, recherche d'une autre version de « {title} »"));
                    let first = artist.split([',', '&']).next().unwrap_or_default().trim();
                    let query = format!("{title} {first}");
                    // API YouTube Music (avec les artistes), sinon la recherche de yt-dlp
                    let found = api.search_songs(&query).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| {
                        yt.search(&query, "songs")
                            .map(|v| v.into_iter().filter_map(|i| if let Item::Track(t) = i { Some(t) } else { None }).collect())
                            .unwrap_or_default()
                    });
                    if let Ok(p) = yt.download_alternative(&id, title, artist, &found) {
                        r = Ok(p);
                    }
                }
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            // Analyse (silences, volume) dans la foulée, hors du fil de lecture
            let r = r.map(|p| {
                // Titre déjà en cache : l'analyse est relue au lieu d'être refaite
                let a = crate::audio_cache::load_analysis(&p).unwrap_or_else(|| {
                    let a = analysis::analyze(&p);
                    crate::audio_cache::save_analysis(&p, &a);
                    a
                });
                (p, a)
            });
            let _ = tx.send(Event::Downloaded(id, r));
        });
    }

    fn on_event(&mut self, ev: Event) {
        if let Event::Downloaded(id, Err(_)) = &ev {
            self.dl_done.remove(id);
        }
        match ev {
            Event::Downloaded(id, Ok(entry)) => {
                self.pending.remove(&id);
                if let Some(b) = entry.1.bpm {
                    self.bpm.insert(id.clone(), b);
                    self.bpm_dirty = true;
                }
                self.dl_done.remove(&id);
                // Titre lu en flux : on connaît maintenant sa vraie fin (silence final)
                if let Some(d) = self.current.as_mut().filter(|d| d.track.id == id && self.streaming) {
                    if let (Some(e), true) = (entry.1.end, self.trim_silence) {
                        d.end = e.min(d.dur.max(e));
                    }
                    self.streaming = false;
                }
                self.ready.insert(id, entry);
            }
            Event::Downloaded(id, Err(e)) if e.starts_with(crate::ytdlp::PAUSE) => {
                // Pause imposée par YouTube : on garde la file, le titre repart tout seul après
                self.pending.remove(&id);
                self.status_at = Instant::now();
                self.status = e.trim_start_matches(crate::ytdlp::PAUSE).to_string();
            }
            Event::Downloaded(id, Err(e)) => {
                self.pending.remove(&id);
                let (title, live) = self.queue.iter().find(|t| t.id == id).map(|t| (t.title.clone(), is_live(&e, t.duration))).unwrap_or((id.clone(), false));
                self.status_at = Instant::now();
                self.status = if live {
                    crate::i18n::trf("« {} » : Direct non pris en charge", &[&title])
                } else if e.contains(NO_FORMAT) {
                    crate::i18n::trf("« {} » : aucun format audio lisible, titre ignoré.", &[&title])
                } else if is_blocked(&e, None) {
                    crate::i18n::trf("« {} » est indisponible sur YouTube, titre ignoré.", &[&title])
                } else {
                    crate::i18n::trf("Échec du téléchargement de « {} » : {}", &[&title, &e])
                };
                // Titre à venir illisible : on le retire de la file pour garder le fondu
                if let Some(pos) = self.queue.iter().position(|t| t.id == id) {
                    let waiting = self.want_play.map(|(w, _)| w == pos).unwrap_or(false);
                    if Some(pos) != self.index && !waiting && self.index.map(|c| pos > c).unwrap_or(false) {
                        self.queue.remove(pos);
                        self.queue_dirty = true;
                    }
                }
                // Si on attendait ce titre, on passe au suivant
                if let Some((i, _)) = self.want_play {
                    if self.queue.get(i).map(|t| t.id == id).unwrap_or(false) {
                        self.want_play = None;
                        if i + 1 < self.queue.len() {
                            self.request(i + 1, 0.0);
                        }
                    }
                }
            }
            Event::Radio(seed, res) => {
                self.radio_loading = false;
                match res {
                    Ok(items) => {
                        let known: HashSet<String> = self.queue.iter().map(|t| t.id.clone()).collect();
                        let new: Vec<Track> = items
                            .into_iter()
                            .filter_map(|i| if let Item::Track(t) = i { Some(t) } else { None })
                            .filter(|t| t.id != seed && !known.contains(&t.id))
                            .collect();
                        self.queue.extend(new);
                        self.queue_dirty = true;
                    }
                    Err(e) => {
                        self.status_at = Instant::now();
                        self.status = crate::i18n::trf("Radio indisponible : {}", &[e.trim_start_matches(crate::ytdlp::PAUSE)]);
                    }
                }
            }
        }
    }

    // ---------- Boucle de lecture ----------

    fn tick(&mut self) {
        // 0. Outils prêts après coup : relance le téléchargement en attente
        if let Some((i, _)) = self.want_play {
            if let Some(id) = self.queue.get(i).map(|t| t.id.clone()) {
                self.ensure_download(&id);
            }
        }
        // 1. Titre demandé prêt ? On le lance.
        if let Some((i, fade)) = self.want_play {
            if let Some(t) = self.queue.get(i) {
                if self.ready.contains_key(&t.id) {
                    self.want_play = None;
                    self.start(i, fade);
                } else if self.stream && self.resume_seek.is_none() && !self.start_paused && self.stream_ready(&t.id) {
                    // Pas encore téléchargé : on démarre dès que le début du fichier est là
                    if self.start_streaming(i, fade) {
                        self.want_play = None;
                    }
                }
            } else {
                self.want_play = None;
            }
        }

        // 2. Fondus en cours
        let now = Instant::now();
        let vol = self.gain();
        self.fading_out.retain(|f| {
            let t = (now - f.start).as_secs_f64() / f.len;
            if t >= 1.0 {
                f.player.stop();
                false
            } else {
                let (v, hp, lp) = curve_out(f.style, t as f32);
                f.player.set_volume(vol * f.gain * v);
                f.fx.set(hp, lp);
                true
            }
        });
        if let (Some((start, len)), Some(d)) = (self.fade_in, &self.current) {
            let t = (now - start).as_secs_f64() / len;
            if t >= 1.0 {
                d.player.set_volume(vol * d.gain);
                d.fx.reset();
                self.fade_in = None;
            } else {
                let (v, hp, lp) = curve_in(self.fade_style, t as f32);
                d.player.set_volume(vol * d.gain * v);
                d.fx.set(hp, lp);
            }
        }
        // Après un enchaînement calé, la vitesse revient doucement à la normale (≈ 3 s)
        if self.fade_in.is_none() {
            if let Some(d) = self.current.as_mut() {
                if (d.speed - 1.0).abs() > 0.0005 {
                    d.speed += (1.0 - d.speed) * 0.013;
                    if (d.speed - 1.0).abs() <= 0.0005 {
                        d.speed = 1.0;
                    }
                    d.fx.set_rate(d.speed);
                }
            }
        }
        self.cleanup_cache();

        if self.paused {
            return;
        }
        let (Some(i), Some(d)) = (self.index, &self.current) else { return };
        let pos = d.fx.pos();
        let dur = d.dur;
        // Fin réelle : le silence final ne compte pas (fondu sans trou)
        let remaining = d.end - pos;
        let ended = d.player.empty() || (d.end < dur && pos >= d.end);
        let seed_id = d.track.id.clone();
        let len = self.queue.len();
        let next = if self.end_mode == EndMode::One {
            Some(i)
        } else if i + 1 < len {
            Some(i + 1)
        } else if self.end_mode == EndMode::Loop && len > 1 {
            Some(0)
        } else {
            None
        };

        // 3. Fin de file : on prolonge avec une radio du dernier titre
        if i + 1 >= len && self.end_mode == EndMode::Radio && !self.radio_loading && pos > 5.0 && self.yt.cooldown_left().is_none() {
            self.radio_loading = true;
            let (yt, tx, seed) = (self.yt.clone(), self.ev_tx.clone(), seed_id);
            std::thread::spawn(move || {
                let r = yt.radio(&seed);
                let _ = tx.send(Event::Radio(seed, r));
            });
        }

        // 4. Préchargement des titres suivants, un par un pour ne pas brusquer YouTube :
        //    le suivant dès 2 s de lecture, puis les autres dès que le précédent est prêt.
        //    Préchargement désactivé : seulement le suivant, 45 s avant la fin (pour le fondu)
        let ahead = if self.preload_ahead { PRELOAD } else { 1 };
        if pos > 2.0 && (self.preload_ahead || remaining < 45.0) && self.end_mode != EndMode::One {
            for k in 1..=ahead {
                let j = if i + k < len {
                    i + k
                } else if self.end_mode == EndMode::Loop && len > 1 {
                    (i + k) % len
                } else {
                    break;
                };
                let id = self.queue[j].id.clone();
                if self.ready.contains_key(&id) {
                    continue;
                }
                if self.pending.is_empty() {
                    self.ensure_download(&id);
                }
                break;
            }
        }

        // 4 ter. Minuteur de mise en veille : fondu de sortie puis pause
        if let Some(when) = self.sleep {
            let due = match when {
                Some(t) => Instant::now() >= t,
                None => remaining <= SLEEP_FADE as f64,
            };
            if due && self.sleep_fade.is_none() {
                self.sleep_fade = Some(Instant::now());
            }
            if let Some(t) = self.sleep_fade {
                self.apply_volume();
                if t.elapsed().as_secs_f32() >= SLEEP_FADE {
                    self.sleep = None;
                    self.sleep_fade = None;
                    self.pause();
                    self.apply_volume();
                }
                // Pas de fondu enchaîné vers le titre suivant pendant l'endormissement
                return;
            }
        }

        // 4 bis. Aléatoire intelligent (avant de choisir la transition)
        if next.is_some_and(|n| n == i + 1) {
            self.smart_shuffle(i, remaining);
        }

        // 5. Fondu enchaîné automatique
        if let (None, Some(next)) = (self.want_play, next) {
            let cf = self.crossfade as f64;
            let next_ready = self.ready.contains_key(&self.queue[next].id);
            if cf > 0.0 && next_ready && dur > cf * 2.0 && self.fade_in.is_none() {
                let (start_at, len, sync) = self.plan_mix(next, cf);
                if pos >= start_at {
                    // Titre entrant : on se place sur son premier temps, décalé du retard pris
                    // depuis le temps prévu, pour que les temps tombent ensemble
                    let seek = sync.map(|(beat, rate)| (beat + (pos - start_at) * rate as f64, rate));
                    let len = if sync.is_some() { len } else { (d_end(&self.current) - pos).clamp(0.5, len) };
                    self.next_mix = Some((self.automix.style, seek.map(|s| s.0), seek.map(|s| s.1).unwrap_or(1.0)));
                    self.start(next, len);
                    return;
                }
            }
            if ended {
                // Silence final coupé sans fondu possible : petit fondu de 0,3 s
                self.request(next, if self.player_empty() { 0.0 } else { 0.3 });
            }
        }
    }

    /// Prépare l'enchaînement vers `next` : (position de départ dans le titre en cours,
    /// durée du fondu, calage éventuel = (premier temps du titre entrant, vitesse))
    fn plan_mix(&self, next: usize, cf: f64) -> (f64, f64, Option<(f64, f32)>) {
        let Some(d) = &self.current else { return (f64::MAX, cf, None) };
        if !self.automix.sync || self.streaming {
            return (d.end - cf, cf, None);
        }
        let an_in = self.ready.get(&self.queue[next].id).map(|(_, a)| *a);
        mix_plan(&d.an, d.end, d.fx.pos(), an_in.as_ref(), self.trim_silence, cf)
    }

    /// Aléatoire intelligent : parmi les titres déjà prêts juste après, on avance celui
    /// dont le tempo colle le mieux au titre en cours (une fois par titre)
    fn smart_shuffle(&mut self, i: usize, remaining: f64) {
        if !(self.automix.smart_shuffle && self.shuffled) || self.smart_done == Some(i) || remaining > 40.0 {
            return;
        }
        self.smart_done = Some(i);
        let Some(b_out) = self.current.as_ref().and_then(|d| d.an.bpm) else { return };
        let gap = |j: usize| -> Option<f32> {
            let t = self.queue.get(j)?;
            let b = self.ready.get(&t.id)?.1.bpm?;
            Some((tempo_ratio(b_out, b) - 1.0).abs())
        };
        let first = gap(i + 1).unwrap_or(f32::MAX);
        if first <= MAX_TEMPO_GAP / 2.0 {
            return;
        }
        let best = (i + 2..(i + 1 + PRELOAD).min(self.queue.len()))
            .filter_map(|j| gap(j).map(|g| (j, g)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((j, g)) = best {
            if g <= MAX_TEMPO_GAP && g < first {
                let t = self.queue.remove(j);
                self.queue.insert(i + 1, t);
                self.queue_dirty = true;
            }
        }
    }

    fn start(&mut self, i: usize, fade: f64) {
        let track = self.queue[i].clone();
        let Some((path, an)) = self.ready.get(&track.id).cloned() else { return };
        if self.cache_mb > 0 {
            crate::audio_cache::touch(&path);
        }
        let source = match std::fs::File::open(&path).map_err(|e| e.to_string()).and_then(|f| Decoder::try_from(f).map_err(|e| e.to_string())) {
            Ok(s) => s,
            Err(e) => {
                self.status_at = Instant::now();
                self.status = crate::i18n::trf("Lecture impossible : {}", &[&e.to_string()]);
                self.ready.remove(&track.id);
                let _ = std::fs::remove_file(&path);
                return;
            }
        };
        self.streaming = false;
        self.launch(i, fade, source, an);
    }

    /// Lance un titre pas encore entièrement téléchargé (lecture au fil du téléchargement).
    /// Renvoie faux si le début du fichier ne suffit pas encore : on réessaiera.
    fn start_streaming(&mut self, i: usize, fade: f64) -> bool {
        let track = self.queue[i].clone();
        let Some(done) = self.dl_done.get(&track.id).cloned() else { return false };
        let path = self.yt.cache_dir().join(format!("{}.m4a", track.id));
        let Ok(f) = crate::stream::GrowingFile::open(&path, done) else { return false };
        let source = match rodio::decoder::DecoderBuilder::new().with_data(f).with_hint("m4a").with_seekable(false).build() {
            Ok(s) => s,
            Err(_) => return false,
        };
        self.streaming = true;
        // Analyse inconnue pour l'instant : pas de coupe de silence ni d'égalisation sur ce titre
        self.launch(i, fade, source, Analysis::default());
        true
    }

    fn launch(&mut self, i: usize, fade: f64, source: impl Source + Send + 'static, an: Analysis) {
        let track = self.queue[i].clone();
        let dur = source
            .total_duration()
            .map(|d| d.as_secs_f64())
            .or(track.duration)
            .unwrap_or(0.0);

        let track_gain = if self.normalize { an.gain } else { 1.0 };
        let end = match an.end {
            Some(e) if self.trim_silence => e,
            _ => dur,
        };
        let player = Player::connect_new(self.sink.mixer());
        player.set_volume(if fade > 0.0 { 0.0 } else { self.gain() * track_gain });
        let fx = crate::fx::FxCtrl::new();
        let (style, mix_seek, speed) = self.next_mix.take().unwrap_or((0, None, 1.0));
        if fade > 0.0 {
            // Filtres de départ du titre entrant (avant le premier son, pas d'à-coup)
            let (_, hp, lp) = curve_in(style, 0.0);
            fx.set(hp, lp);
        }
        player.append(crate::fx::FxSource::new(source, fx.clone()));
        fx.set_rate(speed);
        if let Some(p) = self.resume_seek.take() {
            let _ = player.try_seek(Duration::from_secs_f64(p));
        } else if let Some(p) = mix_seek {
            let _ = player.try_seek(Duration::from_secs_f64(p.max(0.0)));
        } else if self.trim_silence && an.lead > 0.0 {
            // Saute le silence d'ouverture
            let _ = player.try_seek(Duration::from_secs_f64(an.lead));
        }
        let start_paused = std::mem::take(&mut self.start_paused);
        if start_paused {
            player.pause();
        }

        let prev_id = self.current.as_ref().map(|d| d.track.id.clone());
        if let Some(old) = self.current.take() {
            if fade > 0.0 {
                self.fading_out.push(Fade { player: old.player, start: Instant::now(), len: fade, id: old.track.id, gain: old.gain, fx: old.fx, style });
            } else {
                old.player.stop();
            }
        }
        if fade <= 0.0 {
            // Changement sec : on coupe aussi les fondus restants
            for f in self.fading_out.drain(..) {
                f.player.stop();
            }
        }
        self.fade_in = if fade > 0.0 { Some((Instant::now(), fade)) } else { None };
        self.fade_style = style;
        if !start_paused {
            // Notification seulement pour un nouveau titre, fenêtre en arrière-plan
            let same = prev_id.as_deref() == Some(track.id.as_str());
            if self.notify && !same && !crate::notify::window_in_front(self.hwnd) {
                crate::notify::track(&track);
            }
            crate::history::add(&track);
        }
        self.trim_disk_cache();
        self.current = Some(Deck { player, track, dur, end, gain: track_gain, an, fx, speed });
        self.index = Some(i);
        self.paused = start_paused;
        self.status.clear();
        self.update_integrations(true);
        self.save_state();
    }

    /// Assez de données reçues pour lancer la lecture pendant le téléchargement ?
    fn stream_ready(&self, id: &str) -> bool {
        if !self.pending.contains(id) || !self.dl_done.contains_key(id) {
            return false;
        }
        let path = self.yt.cache_dir().join(format!("{id}.m4a"));
        // ~20 s d'audio en 128 kb/s : de quoi ne pas rattraper le téléchargement
        std::fs::metadata(path).map(|m| m.len() >= 320 * 1024).unwrap_or(false)
    }

    /// Titres à ne jamais supprimer : le précédent, l'actuel, ceux en fondu et les suivants préchargés
    fn keep_ids(&self) -> HashSet<String> {
        let len = self.queue.len().max(1);
        let mut keep: HashSet<String> = match self.index {
            Some(i) => (0..=PRELOAD + 1).filter_map(|k| self.queue.get((i + len - 1 + k) % len).map(|t| t.id.clone())).collect(),
            None => HashSet::new(),
        };
        keep.extend(self.fading_out.iter().map(|f| f.id.clone()));
        keep
    }

    /// Cache persistant : repasse sous la taille choisie en retirant les titres écoutés il y a le plus longtemps
    fn trim_disk_cache(&self) {
        if self.cache_mb > 0 {
            crate::audio_cache::trim(self.yt.cache_dir(), self.cache_mb as u64 * 1024 * 1024, &self.keep_ids());
        }
    }

    /// Libère les titres qui ne servent plus (supprimés du disque si le cache est temporaire)
    fn cleanup_cache(&mut self) {
        if self.index.is_none() || self.ready.len() < PRELOAD + 4 {
            return;
        }
        let keep = self.keep_ids();
        let drop: Vec<String> = self.ready.keys().filter(|k| !keep.contains(*k)).cloned().collect();
        for id in drop {
            if let Some((p, _)) = self.ready.remove(&id) {
                if self.cache_mb == 0 {
                    let _ = std::fs::remove_file(&p);
                    let _ = std::fs::remove_file(p.with_extension("json"));
                }
            }
        }
    }

    fn publish(&mut self) {
        if !self.status.is_empty() && self.status_at.elapsed() > Duration::from_secs(8) {
            self.status.clear();
        }
        let mut s = self.shared.lock().unwrap();
        // La file n'est recopiée pour l'interface que si elle a changé
        if std::mem::take(&mut self.queue_dirty) {
            s.queue = Arc::new(self.queue.clone());
        }
        s.sleep = self.sleep.map(|w| match w {
            Some(t) => t.saturating_duration_since(Instant::now()).as_secs_f64(),
            None => -1.0,
        });
        if std::mem::take(&mut self.bpm_dirty) {
            s.bpm = Arc::new(self.bpm.clone());
        }
        s.index = self.index;
        s.paused = self.paused;
        s.loading = self.want_play.is_some();
        s.preload.clear();
        if let Some(i) = self.index {
            let len = self.queue.len();
            for k in 1..=(if self.preload_ahead { PRELOAD } else { 1 }) {
                let j = if i + k < len {
                    i + k
                } else if self.end_mode == EndMode::Loop && len > 1 {
                    (i + k) % len
                } else {
                    break;
                };
                let id = &self.queue[j].id;
                s.preload.push(if self.ready.contains_key(id) { 2 } else if self.pending.contains(id) { 1 } else { 0 });
            }
        }
        s.status.clone_from(&self.status);
        if let Some(d) = &self.current {
            s.pos = d.fx.pos();
            s.dur = d.dur;
        } else {
            s.pos = 0.0;
            s.dur = 0.0;
        }
        drop(s);
        // Ne redessine que si quelque chose bouge (lecture en cours) ou a changé
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.index, self.paused, self.want_play.is_some(), self.queue.len(), &self.status, self.current.is_some()).hash(&mut h);
        let sig = h.finish();
        let playing = self.current.is_some() && !self.paused;
        if playing || sig != self.last_sig {
            self.last_sig = sig;
            (self.repaint)();
        }
    }

    // ---------- Intégrations ----------

    fn update_integrations(&mut self, new_track: bool) {
        let Some(d) = &self.current else { return };
        let pos = Duration::from_secs_f64(d.fx.pos());
        let (track, dur, paused) = (d.track.clone(), d.dur, self.paused);

        if let Some(m) = &mut self.media {
            if new_track {
                let thumb = track.thumbnail();
                let _ = m.set_metadata(MediaMetadata {
                    title: Some(&track.title),
                    artist: Some(&track.artist),
                    album: None,
                    cover_url: Some(&thumb),
                    duration: (dur > 0.0).then(|| Duration::from_secs_f64(dur)),
                });
            }
            let progress = Some(MediaPosition(pos));
            let _ = m.set_playback(if paused { MediaPlayback::Paused { progress } } else { MediaPlayback::Playing { progress } });
        }

        self.update_discord(&track, pos.as_secs_f64(), dur, paused);
    }

    fn update_discord(&mut self, track: &Track, pos: f64, dur: f64, paused: bool) {
        if self.discord_id.trim().is_empty() {
            return;
        }
        if self.discord.is_none() {
            if let Some(t) = self.discord_retry {
                if t.elapsed() < Duration::from_secs(30) {
                    return;
                }
            }
            let mut c = DiscordIpcClient::new(self.discord_id.trim());
            if c.connect().is_ok() {
                self.discord = Some(c);
            } else {
                self.discord_retry = Some(Instant::now());
                return;
            }
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let thumb = track.thumbnail();
        let url = track.url();
        let state = if paused { crate::i18n::trf("{} · en pause", &[&track.artist]) } else { track.artist.clone() };
        let mut act = activity::Activity::new()
            .activity_type(activity::ActivityType::Listening)
            .details(track.title.as_str())
            .state(state)
            .assets(activity::Assets::new().large_image(thumb.as_str()).large_text(track.title.as_str()))
            .buttons(vec![activity::Button::new(tr("Écouter sur YouTube Music"), url.as_str())]);
        if !paused && dur > 0.0 {
            let start = now - pos as i64;
            act = act.timestamps(activity::Timestamps::new().start(start).end(start + dur as i64));
        }
        if let Some(c) = &mut self.discord {
            if c.set_activity(act).is_err() {
                // Discord fermé : on retentera plus tard
                self.discord = None;
                self.discord_retry = Some(Instant::now());
            }
        }
    }
}

fn create_media_controls(hwnd: Option<isize>, tx: Sender<Cmd>) -> Option<MediaControls> {
    #[cfg(windows)]
    let hwnd = Some(hwnd? as *mut std::ffi::c_void);
    #[cfg(not(windows))]
    let hwnd = hwnd.map(|_| std::ptr::null_mut());

    let cfg = PlatformConfig { display_name: "EncoreTube", dbus_name: "encoretube", hwnd };
    let mut controls = MediaControls::new(cfg).ok()?;
    let tx = Mutex::new(tx);
    controls
        .attach(move |e| {
            let cmd = match e {
                MediaControlEvent::Play => Cmd::Play,
                MediaControlEvent::Pause => Cmd::Pause,
                MediaControlEvent::Toggle => Cmd::TogglePause,
                MediaControlEvent::Next => Cmd::Next,
                MediaControlEvent::Previous => Cmd::Prev,
                MediaControlEvent::Stop => Cmd::Pause,
                MediaControlEvent::SetPosition(MediaPosition(p)) => Cmd::Seek(p.as_secs_f64()),
                _ => return,
            };
            let _ = tx.lock().unwrap().send(cmd);
        })
        .ok()?;
    Some(controls)
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct SavedState {
    pub queue: Vec<Track>,
    pub index: usize,
    pub pos: f64,
}

fn state_path() -> std::path::PathBuf {
    crate::config::base_dir().join("state.json")
}

pub fn load_state() -> Option<(Vec<Track>, usize, f64)> {
    let s = std::fs::read_to_string(state_path()).ok()?;
    let st: SavedState = serde_json::from_str(&s).ok()?;
    Some((st.queue, st.index, st.pos))
}

/// Identifiant de la sortie audio par défaut de Windows (vide si aucune)
fn default_device_id() -> String {
    use rodio::cpal::traits::HostTrait;
    rodio::cpal::default_host()
        .default_output_device()
        .and_then(|d| rodio::DeviceTrait::id(&d).ok())
        .map(|i| format!("{i:?}"))
        .unwrap_or_default()
}

/// Tempo des titres déjà dans le cache audio persistant (lu dans leurs fichiers d'analyse)
fn cached_bpm(dir: &std::path::Path) -> HashMap<String, f32> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                .filter_map(|e| {
                    let id = e.path().file_stem()?.to_str()?.to_string();
                    let a: Analysis = serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
                    Some((id, a.bpm?))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Fin réelle du titre en cours
fn d_end(d: &Option<Deck>) -> f64 {
    d.as_ref().map(|d| d.end).unwrap_or(0.0)
}

/// Basses coupées pendant un mélange (Hz)
const SWAP_HP: f32 = 300.0;

/// Titre sortant : (volume, passe-haut, passe-bas) à l'instant t ∈ [0, 1] du fondu
fn curve_out(style: u8, t: f32) -> (f32, f32, f32) {
    use crate::fx::{HP_OFF, LP_OFF};
    match style {
        // Mélange : plein volume jusqu'au milieu, puis on lui retire ses basses et il s'efface
        1 => {
            let swap = ((t - 0.45) / 0.1).clamp(0.0, 1.0);
            let hp = HP_OFF * (SWAP_HP / HP_OFF).powf(swap);
            let v = if t < 0.5 { 1.0 } else { ((t - 0.5) * 2.0 * FRAC_PI_2).cos() };
            (v, hp, LP_OFF)
        }
        // Montée : le titre sortant s'amincit (passe-haut qui grimpe) et s'efface sur la fin
        2 => {
            let hp = HP_OFF * (1500.0 / HP_OFF).powf(t.powf(1.5));
            let v = if t < 0.6 { 1.0 } else { ((t - 0.6) / 0.4 * FRAC_PI_2).cos() };
            (v, hp, LP_OFF)
        }
        _ => ((t * FRAC_PI_2).cos(), HP_OFF, LP_OFF),
    }
}

/// Titre entrant : (volume, passe-haut, passe-bas) à l'instant t ∈ [0, 1] du fondu
fn curve_in(style: u8, t: f32) -> (f32, f32, f32) {
    use crate::fx::{HP_OFF, LP_OFF};
    match style {
        // Mélange : entre sans ses basses, puis les récupère au milieu (échange des basses)
        1 => {
            let swap = ((t - 0.45) / 0.1).clamp(0.0, 1.0);
            let hp = SWAP_HP * (HP_OFF / SWAP_HP).powf(swap);
            let v = ((t * 2.0).min(1.0) * FRAC_PI_2).sin();
            (v, hp, LP_OFF)
        }
        // Montée : arrive étouffé (passe-bas) et s'ouvre progressivement
        2 => {
            let lp = 250.0 * (LP_OFF / 250.0).powf(t * t);
            ((t * FRAC_PI_2).sin(), HP_OFF, lp)
        }
        _ => ((t * FRAC_PI_2).sin(), HP_OFF, LP_OFF),
    }
}

/// Calcul de l'enchaînement (sans état, testable) : voir `Engine::plan_mix`
fn mix_plan(an_out: &Analysis, end_out: f64, pos: f64, an_in: Option<&Analysis>, trim: bool, cf: f64) -> (f64, f64, Option<(f64, f32)>) {
    let simple = (end_out - cf, cf, None);
    let Some(an_in) = an_in else { return simple };
    let (Some(b_out), Some(b_in)) = (an_out.bpm, an_in.bpm) else { return simple };
    let rate = tempo_ratio(b_out, b_in);
    if (rate - 1.0).abs() > MAX_TEMPO_GAP {
        return simple;
    }
    // Durée du fondu en temps entiers (multiple de 4, au moins 8 temps)
    let p_out = 60.0 / b_out as f64;
    let beats = ((cf / p_out / 4.0).round() * 4.0).max(8.0);
    let len = beats * p_out;
    // Départ sur un temps (début de mesure) du titre en cours, assez tôt pour finir avant sa fin
    let k = ((end_out - len - an_out.beat) / p_out).floor();
    let k = (k / 4.0).floor() * 4.0;
    if k < 0.0 {
        return simple;
    }
    let start_at = an_out.beat + k * p_out;
    if start_at + 0.1 < pos {
        return simple;
    }
    // Premier temps du titre entrant après son silence d'ouverture
    let p_in = 60.0 / b_in as f64;
    let lead = if trim { an_in.lead } else { 0.0 };
    let mut beat = an_in.beat;
    if beat < lead {
        beat += ((lead - beat) / p_in).ceil() * p_in;
    }
    (start_at, len, Some((beat, rate)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::{Decoder, Source};

    #[test]
    fn direct_pas_remplace() {
        let no_format = "ERROR: [youtube] abc: Requested format is not available. Use --list-formats";
        assert!(is_live(no_format, None) && !is_blocked(no_format, None));
        // Durée connue : titre normal, on cherche une autre version
        assert!(!is_live(no_format, Some(210.0)) && is_blocked(no_format, Some(210.0)));
        assert!(is_blocked("ERROR: [youtube] abc: Video unavailable", None));
    }

    /// Pistes synthétiques A (sortant) et B (entrant) : les grosses caisses de B, jouées à la
    /// vitesse calculée et à partir du point calculé, doivent tomber sur les temps de A
    /// Où tombe vraiment la première attaque d'un fichier décodé (décalage du décodeur AAC)
    #[test]
    fn premiere_attaque() {
        let Ok(a) = std::env::var("YTM_TEST_MIX_A") else { return };
        let src = Decoder::try_from(std::fs::File::open(&a).unwrap()).unwrap();
        let (sr, ch) = (src.sample_rate().get() as f64, src.channels().get() as usize);
        let mono: Vec<f32> = src.take((sr * 3.0) as usize * ch).collect::<Vec<_>>().chunks(ch).map(|f| f[0] as f32).collect();
        let first = mono.iter().position(|x| x.abs() > 0.02).unwrap();
        println!("première attaque à {:.4} s", first as f64 / sr);
    }

    #[test]
    fn temps_cales() {
        let (Ok(a), Ok(b)) = (std::env::var("YTM_TEST_MIX_A"), std::env::var("YTM_TEST_MIX_B")) else { return };
        let (pa, pb) = (std::path::Path::new(&a), std::path::Path::new(&b));
        let (an_a, an_b) = (crate::analysis::analyze(pa), crate::analysis::analyze(pb));
        let end_a = 60.0;
        // Le lecteur déclenche avec un peu de retard (tick de 40 ms) : on le simule
        let (start_at, len, sync) = mix_plan(&an_a, end_a, 0.0, Some(&an_b), true, 8.0);
        let (beat, rate) = sync.expect("tempos proches : calage attendu");
        let late = 0.031;
        let seek = beat + late * rate as f64;
        println!("A {:?}/{:.3}  B {:?}/{:.3}  départ {start_at:.3} durée {len:.3} vitesse {rate:.4}", an_a.bpm, an_a.beat, an_b.bpm, an_b.beat);

        // Rendu du titre entrant seul, à partir du point de départ réel
        let ctrl = crate::fx::FxCtrl::new();
        ctrl.set_rate(rate);
        let mut src = crate::fx::FxSource::new(Decoder::try_from(std::fs::File::open(pb).unwrap()).unwrap(), ctrl);
        src.try_seek(std::time::Duration::from_secs_f64(seek)).unwrap();
        let (sr, ch) = (src.sample_rate().get() as f64, src.channels().get() as usize);
        let frames = (len * sr) as usize;
        let mono: Vec<f32> = src.take(frames * ch).collect::<Vec<_>>().chunks(ch).map(|f| f.iter().map(|x| *x as f32).sum::<f32>() / ch as f32).collect();
        // Attaques : énergie par blocs de 2 ms, montée brusque
        let blk = (sr * 0.002) as usize;
        let env: Vec<f32> = mono.chunks(blk).map(|c| c.iter().map(|x| x * x).sum::<f32>()).collect();
        let max = env.iter().copied().fold(0f32, f32::max);
        let mut hits = vec![];
        let mut i = 1;
        while i < env.len() {
            if env[i] > max * 0.3 && env[i - 1] < max * 0.1 {
                hits.push(i as f64 * 0.002);
                i += (0.15 / 0.002) as usize;
            }
            i += 1;
        }
        // Temps de A pendant la transition, vus depuis le départ réel (start_at + late)
        let p_a = 60.0 / an_a.bpm.unwrap() as f64;
        let mut errs: Vec<f64> = hits
            .iter()
            .filter(|h| **h > 0.05)
            .map(|h| {
                let d = ((start_at + late + h - an_a.beat) / p_a).rem_euclid(1.0);
                d.min(1.0 - d) * p_a
            })
            .collect();
        errs.sort_by(f64::total_cmp);
        let (med, max) = (errs[errs.len() / 2], errs[errs.len() - 1]);
        println!("{} grosses caisses, écart médian {:.1} ms, max {:.1} ms", errs.len(), med * 1000.0, max * 1000.0);
        assert!(errs.len() >= 12, "trop peu d'attaques détectées");
        assert!(med < 0.02 && max < 0.05, "temps décalés : médian {:.0} ms, max {:.0} ms", med * 1000.0, max * 1000.0);
    }
}
