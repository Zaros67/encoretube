//! Interface : barre latérale, liste, file d'attente, lecteur, réglages,
//! palette de commandes (Ctrl+K), notifications et écran d'accueil.

use crate::i18n::{tr, trf};
use crate::config::{self, ColorMode, EndMode, SavedPlaylist};
use crate::offline::Status;
use crate::player::{Cmd, Shared};
use crate::ui_kit::{self as k, Icon, BG, BORDER, HOVER, SELECTED, SURFACE, SURFACE_2, TEXT, TEXT_2, TEXT_FAINT, TEXT_WEAK};
use crate::ytdlp::{Item, Track};
use crate::{connect, screens, App, Source, View, REPO_URL, VERSION};
use eframe::egui::{self, Color32, CornerRadius, Margin, Rect, RichText, Sense, Stroke};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
pub enum ToastKind {
    Info,
    Success,
    Warn,
}

pub struct Toast {
    pub text: String,
    pub kind: ToastKind,
    pub at: Instant,
}

/// Type d'un message posé dans `self.error` (sans type explicite) : deviné sur quelques mots
fn toast_kind(msg: &str) -> ToastKind {
    let m = msg.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| m.contains(w));
    if has(&["impossible", "introuvable", "refus", "échec", "failed", "couldn't", "unavailable"]) {
        ToastKind::Warn
    } else if has(&["déconnecté", "signed out"]) {
        // contient « connecté » sans être une réussite
        ToastKind::Info
    } else if has(&["connecté", "ajouté", "importée", "connected", "added to", "imported"]) {
        ToastKind::Success
    } else {
        ToastKind::Info
    }
}

fn item_key(i: &Item) -> &str {
    match i {
        Item::Track(t) => &t.id,
        Item::Playlist { url, .. } => url,
    }
}

/// Ce que la liste affichée recalculait à chaque image : lignes visibles, numéros, compteurs.
/// Refait tout seul dès que `results` ou le filtre change (voir `fresh`). Il ne sert qu'à l'affichage :
/// un clic relit toujours `results`, donc un cache périmé ne peut pas lancer un autre titre.
#[derive(Default)]
struct ListCache {
    ptr: usize,
    len: usize,
    ends: (String, String),
    filter: String,
    /// Index (dans `results`) des lignes qui passent le filtre
    visible: Vec<usize>,
    /// Rang parmi les titres de chaque ligne de `results`
    track_idx: Vec<usize>,
    n_tracks: usize,
    /// Titres parmi les lignes visibles
    shown_tracks: usize,
    /// Durée cumulée des titres visibles, et nombre de ceux dont la durée est inconnue
    secs: f64,
    no_dur: usize,
    /// Pochettes de l'en-tête : les 4 premiers titres différents, ou un seul s'il y en a moins
    mosaic: Vec<String>,
}

/// Largeur maximale de la liste de titres et de son en-tête (colonne centrée au-delà)
const LIST_W: f32 = 1040.0;

/// « 1 titre », « 12 titres »
fn tracks_label(n: usize) -> String {
    if n == 1 { tr("1 titre").to_string() } else { trf("{} titres", &[&n.to_string()]) }
}

/// Durée totale de `n` titres dont `missing` sans durée connue : « 33 min », « 2 h 05 »,
/// « plus de … » s'il en manque quelques-unes, rien s'il en manque plus du quart
fn total_label(secs: f64, missing: usize, n: usize) -> Option<String> {
    if n == 0 || secs <= 0.0 || missing * 4 > n {
        return None;
    }
    let m = ((secs / 60.0).round() as u64).max(1);
    let d = if m < 60 { format!("{m} min") } else { trf("{} h {}", &[&(m / 60).to_string(), &format!("{:02}", m % 60)]) };
    Some(if missing > 0 { trf("plus de {}", &[&d]) } else { d })
}

/// Durée des titres après le rang `c` : (secondes, titres sans durée connue)
fn sum_rest(queue: &[Track], c: usize) -> (f64, usize) {
    queue.iter().skip(c + 1).fold((0.0, 0), |(s, m), t| match t.duration {
        Some(d) => (s + d, m),
        None => (s, m + 1),
    })
}

/// `sum_rest` gardé tant que la file et le titre en cours ne changent pas (relu au plus toutes les 2 s,
/// pour les durées apprises entre-temps) : la file peut compter des milliers de titres
fn queue_rest(queue: &[Track], c: usize) -> (f64, usize) {
    let id = |t: Option<&Track>| t.map_or(String::new(), |t| t.id.clone());
    UI.with(|u| {
        let mut u = u.borrow_mut();
        if let Some((len, cur, next, last, at, v)) = &u.queue {
            let same = *len == queue.len() && *cur == c && queue.get(c + 1).map_or("", |t| &t.id) == next && queue.last().map_or("", |t| &t.id) == last;
            if same && at.elapsed() < Duration::from_secs(2) {
                return *v;
            }
        }
        let v = sum_rest(queue, c);
        u.queue = Some((queue.len(), c, id(queue.get(c + 1)), id(queue.last()), Instant::now(), v));
        v
    })
}

/// Bande de `max` px au plus, centrée dans `r` (sur un pixel entier)
fn center_x(r: Rect, max: f32) -> Rect {
    if r.width() <= max {
        return r;
    }
    let left = (r.center().x - max / 2.0).round();
    Rect::from_min_max(egui::pos2(left, r.top()), egui::pos2(left + max, r.bottom()))
}

impl ListCache {
    /// Même liste (adresse, longueur, première et dernière ligne) et même filtre
    fn fresh(&self, results: &[Item], filter: &str) -> bool {
        self.ptr == results.as_ptr() as usize
            && self.len == results.len()
            && self.filter == filter
            && self.ends.0 == results.first().map_or("", item_key)
            && self.ends.1 == results.last().map_or("", item_key)
    }

    fn build(results: &[Item], filter: &str) -> Self {
        let f = filter.trim().to_lowercase();
        let mut c = ListCache {
            ptr: results.as_ptr() as usize,
            len: results.len(),
            ends: (results.first().map_or("", item_key).to_string(), results.last().map_or("", item_key).to_string()),
            filter: filter.to_string(),
            ..Default::default()
        };
        for (i, it) in results.iter().enumerate() {
            c.track_idx.push(c.n_tracks);
            let (a, b, track) = match it {
                Item::Track(t) => (&t.title, &t.artist, Some(t)),
                Item::Playlist { title, subtitle, .. } => (title, subtitle, None),
            };
            if let Some(t) = track {
                c.n_tracks += 1;
                if c.mosaic.len() < 4 && !c.mosaic.contains(&t.id) {
                    c.mosaic.push(t.id.clone());
                }
            }
            if f.is_empty() || a.to_lowercase().contains(&f) || b.to_lowercase().contains(&f) {
                c.visible.push(i);
                if let Some(t) = track {
                    c.shown_tracks += 1;
                    match t.duration {
                        Some(d) => c.secs += d,
                        None => c.no_dur += 1,
                    }
                }
            }
        }
        if c.mosaic.len() < 4 {
            c.mosaic.truncate(1);
        }
        c
    }

    /// Sous-titre de l'en-tête : « 10 titres · 33 min » ; avec un filtre, « 3 sur 10 titres » et la durée de ces 3
    fn info(&self, with_total: bool) -> String {
        let mut s = if self.shown_tracks == self.n_tracks {
            tracks_label(self.n_tracks)
        } else {
            trf("{} sur {}", &[&self.shown_tracks.to_string(), &tracks_label(self.n_tracks)])
        };
        if let Some(d) = total_label(self.secs, self.no_dur, self.shown_tracks).filter(|_| with_total) {
            s += " · ";
            s += &d;
        }
        s
    }
}

/// Caches d'affichage (l'interface est dessinée par un seul fil)
#[derive(Default)]
struct UiState {
    list: Rc<ListCache>,
    /// État hors ligne de la liste affichée : (clé, relevé à, état)
    offline: Option<(String, Instant, Status)>,
    /// Session présente : (relevé à, connexion en cours, réponse)
    cookies: Option<(Instant, bool, bool)>,
    /// Titre en cours au dernier relevé de l'historique, et relecture différée
    recent_id: String,
    recent_due: Option<Instant>,
    /// Durée du reste de la file : (longueur, rang en cours, titre suivant, dernier titre, relevé à, résultat)
    queue: Option<(usize, usize, String, String, Instant, (f64, usize))>,
}

thread_local! {
    static UI: RefCell<UiState> = RefCell::default();
}

fn copy_status(s: &Status) -> Status {
    match *s {
        Status::None => Status::None,
        Status::Queued => Status::Queued,
        Status::Running { done, total } => Status::Running { done, total },
        Status::Saved { missing } => Status::Saved { missing },
    }
}

/// Clé de `offline_delete` pour la confirmation de « Vider » le cache audio (aucune liste ne porte ce nom)
const CONFIRM_CACHE: &str = "\0cache";

/// Opacité d'une vignette : fondu de 150 ms à son arrivée, plus aucun redessin ensuite
fn thumb_alpha(ctx: &egui::Context, id: &str, loaded: bool) -> u8 {
    (ctx.animate_bool_with_time(egui::Id::unique(("thumb", id)), loaded, 0.15) * 255.0) as u8
}

/// Sous cette largeur, les lignes de la liste passent en version compacte
const NARROW_ROWS: f32 = 400.0;

/// Onglets de recherche : libellé, section YouTube Music
pub const SEARCH_TABS: [(&str, &str); 5] = [
    ("Titres", "songs"),
    ("Vidéos", "videos"),
    ("Albums", "albums"),
    ("Artistes", "artists"),
    ("Playlists", "community playlists"),
];

/// Recherche en cours : requête, onglet affiché, résultats déjà chargés par onglet
#[derive(Clone)]
pub struct SearchState {
    pub query: String,
    pub tab: usize,
    pub cache: std::collections::HashMap<usize, Vec<Item>>,
}

#[derive(Default)]
pub struct Palette {
    pub query: String,
    pub sel: usize,
    pub opened: bool,
}

/// Une entrée de la palette de commandes
enum PalAction {
    History,
    Search(String),
    TogglePause,
    Next,
    Prev,
    Liked,
    Home,
    Settings,
    Import,
    Login,
    ToggleQueue,
    UpdateYtdlp,
    Playlist(SavedPlaylist),
    /// Index dans `results` : la liste n'est clonée qu'à l'exécution
    PlayTrack(usize),
}

struct PalItem {
    section: &'static str,
    icon: Icon,
    title: String,
    hint: String,
    /// Lettres trouvées dans `title` (octets), affichées en gras
    hl: Option<(usize, usize)>,
    action: PalAction,
}

const SIDEBAR_W: f32 = 236.0;
const PLAYER_H: f32 = 76.0;

impl App {
    pub fn toast(&mut self, text: impl Into<String>, kind: ToastKind) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        self.toasts.retain(|t| t.text != text);
        self.toasts.push(Toast { text, kind, at: Instant::now() });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
    }

    /// Image complète de l'interface
    pub fn draw(&mut self, ui: &mut egui::Ui, st: &Shared, playing: Option<&Track>) {
        let ctx = ui.ctx().clone();
        // Messages : tout passe par des notifications discrètes
        if !self.error.is_empty() {
            let msg = std::mem::take(&mut self.error);
            let kind = toast_kind(&msg);
            self.toast(msg, kind);
        }
        if st.status != self.last_status {
            self.last_status = st.status.clone();
            if !st.status.is_empty() {
                self.toast(st.status.clone(), ToastKind::Warn);
            }
        }

        self.apply_theme(&ctx);
        self.paint_background(ui);
        self.player_bar(ui, st, playing);
        self.sidebar(ui, &ctx);
        if self.show_lyrics && self.view != View::Settings {
            self.lyrics_panel(ui, playing);
        } else if self.cfg.show_queue && self.view != View::Settings {
            self.queue_panel(ui, st);
        }
        egui::CentralPanel::no_frame().show(ui, |ui| {
            // « Confirmer ? » du cache : oublié en quittant les Réglages
            if !matches!(self.view, View::Settings) && self.offline_delete.as_deref() == Some(CONFIRM_CACHE) {
                self.offline_delete = None;
            }
            match self.view {
                View::Home => self.home_view(ui, &ctx, st),
                View::List => self.list_view(ui, &ctx, playing),
                View::Settings => self.settings_view(ui),
            }
        });
        self.draw_toasts(&ctx);
        if self.palette.is_some() {
            self.palette_window(&ctx, st);
        }
    }

    // ------------------------------------------------------------------ Ambiance

    /// Couleurs du moment selon le mode choisi
    fn apply_theme(&mut self, ctx: &egui::Context) {
        let target = match self.cfg.color_mode {
            ColorMode::Sobre => k::Theme { accent: k::VIOLET, g1: k::VIOLET, g2: k::VIOLET, colorful: false },
            ColorMode::Aurore => k::Theme { accent: k::VIOLET, g1: k::PINK, g2: k::VIOLET, colorful: true },
            ColorMode::Pochette => {
                let a = self.art_color.unwrap_or(k::VIOLET);
                k::Theme { accent: a, g1: a, g2: k::hue_shift(a, 38.0), colorful: true }
            }
        };
        // Transition douce de l'accent quand le titre change
        let cur = k::theme();
        let step = |a: Color32, b: Color32| k::approach(a, b, 0.14);
        let next = k::Theme { accent: step(cur.accent, target.accent), g1: step(cur.g1, target.g1), g2: step(cur.g2, target.g2), colorful: target.colorful };
        // `approach` arrive exactement sur la cible : on ne redessine que tant qu'il reste du chemin
        if next != target {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        k::set_theme(ctx, next);
    }

    /// Fond de toute la fenêtre : aurore de la pochette (ou de la marque), assombrie
    fn paint_background(&mut self, ui: &egui::Ui) {
        let rect = ui.max_rect();
        let p = ui.painter();
        p.rect_filled(rect, 0.0, BG);
        if self.cfg.color_mode == ColorMode::Sobre {
            return;
        }
        let aspect = rect.width() / rect.height().max(1.0);
        let uv = if aspect > 1.0 {
            let h = 1.0 / aspect;
            Rect::from_min_max(egui::pos2(0.0, 0.5 - h / 2.0), egui::pos2(1.0, 0.5 + h / 2.0))
        } else {
            Rect::from_min_max(egui::pos2(0.5 - aspect / 2.0, 0.0), egui::pos2(0.5 + aspect / 2.0, 1.0))
        };
        let strength = 0.42;
        let t = (self.bg_since.elapsed().as_secs_f32() / 1.2).clamp(0.0, 1.0);
        let t = t * t * (3.0 - 2.0 * t);
        let use_art = self.cfg.color_mode == ColorMode::Pochette && self.bg.is_some();
        if use_art {
            if let Some(prev) = &self.bg_prev {
                p.image(prev.tex.id(), rect, uv, Color32::from_white_alpha(((1.0 - t) * strength * 255.0) as u8));
            }
            if let Some(bg) = &self.bg {
                let a = if self.bg_prev.is_some() { t } else { 1.0 };
                p.image(bg.tex.id(), rect, uv, Color32::from_white_alpha((a * strength * 255.0) as u8));
            }
        } else {
            p.image(self.aura.id(), rect, uv, Color32::from_white_alpha((strength * 255.0) as u8));
        }
        // Voile sombre vers le bas pour garder le texte lisible
        k::vertical_gradient(p, rect, Color32::from_black_alpha(40), Color32::from_black_alpha(150));
        if t < 1.0 {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        } else {
            self.bg_prev = None;
        }
    }

    pub fn update_ambiance(&mut self, playing: Option<&Track>) {
        if let Some(t) = playing {
            if let Some(art) = self.thumbs.background(&t.id) {
                self.art_color = Some(art.color);
                if self.bg.as_ref().map(|b| b.id != t.id).unwrap_or(true) {
                    self.bg_prev = self.bg.take();
                    self.bg = Some(crate::Background { id: t.id.clone(), tex: art.tex });
                    self.bg_since = Instant::now();
                }
            }
        }
    }

    // ------------------------------------------------------------------ Barre latérale

    fn sidebar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::Panel::left("sidebar")
            .resizable(false)
            .exact_size(SIDEBAR_W)
            .show_separator_line(true)
            .frame(egui::Frame::new().fill(k::panel_fill()).inner_margin(Margin { left: 10, right: 10, top: 12, bottom: 10 }))
            .show(ui, |ui| {
                // Marque
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(22.0, 22.0)).corner_radius(5.0));
                    ui.label(RichText::new("EncoreTube").font(k::bold(14.0)).color(TEXT));
                });
                ui.add_space(12.0);

                // Recherche / palette de commandes
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), Sense::click());
                let p = ui.painter();
                p.rect(rect, 6.0, if resp.hovered() { HOVER } else { SURFACE_2 }, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
                k::paint_icon_at(p, Rect::from_center_size(egui::pos2(rect.left() + 17.0, rect.center().y), egui::vec2(13.0, 13.0)), Icon::Search, TEXT_WEAK);
                p.text(egui::pos2(rect.left() + 32.0, rect.center().y), egui::Align2::LEFT_CENTER, tr("Rechercher…"), k::regular(13.0), TEXT_WEAK);
                let badge = Rect::from_center_size(egui::pos2(rect.right() - 26.0, rect.center().y), egui::vec2(40.0, 18.0));
                p.rect(badge, 4.0, SURFACE, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
                p.text(badge.center(), egui::Align2::CENTER_CENTER, "Ctrl K", k::regular(10.5), TEXT_FAINT);
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.open_palette();
                }
                ui.add_space(10.0);

                if k::nav_item(ui, tr("Accueil"), Some(Icon::Home), self.view == View::Home).clicked() {
                    self.view = View::Home;
                    self.selected_nav.clear();
                }
                if k::nav_item(ui, tr("Titres likés"), Some(Icon::Heart), self.view == View::List && self.source == Some(Source::Liked)).clicked() {
                    self.open_liked(ctx);
                }
                if k::nav_item(ui, tr("Historique"), Some(Icon::Clock), self.view == View::List && self.source == Some(Source::History)).clicked() {
                    self.open_history(ctx);
                }
                ui.add_space(14.0);

                // Playlists
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    k::section_label(ui, tr("Playlists"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if k::icon_button(ui, Icon::Plus, 22.0, TEXT_WEAK).on_hover_text(tr("Nouvelle playlist")).clicked() {
                            self.show_add = !self.show_add;
                        }
                        if k::icon_button(ui, Icon::Download, 22.0, TEXT_WEAK).on_hover_text(tr("Importer mes playlists YouTube Music")).clicked() {
                            self.import_playlists(ctx);
                        }
                    });
                });
                if self.show_add {
                    ui.add_space(4.0);
                    if let Some(m) = k::segmented(ui, &[(tr("Créer"), None), (tr("Par URL"), None)], self.add_mode) {
                        self.add_mode = m;
                    }
                    ui.add_space(4.0);
                }
                if self.show_add && self.add_mode == 0 {
                    let r = ui.add(egui::TextEdit::singleline(&mut self.new_pl_name).hint_text(tr("Nom de la playlist")).desired_width(f32::INFINITY));
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if (k::button(ui, tr("Créer"), None, true).clicked() || enter) && !self.new_pl_name.trim().is_empty() {
                            let name = self.new_pl_name.clone();
                            self.create_playlist(&name, None);
                            self.new_pl_name.clear();
                            self.show_add = false;
                        }
                        if k::button(ui, tr("Annuler"), None, false).clicked() {
                            self.show_add = false;
                        }
                    });
                }
                if self.show_add && self.add_mode == 1 {
                    let r1 = ui.add(egui::TextEdit::singleline(&mut self.new_pl_url).hint_text(tr("URL de la playlist")).desired_width(f32::INFINITY));
                    let r2 = ui.add(egui::TextEdit::singleline(&mut self.new_pl_name).hint_text(tr("Nom")).desired_width(f32::INFINITY));
                    let enter = (r1.lost_focus() || r2.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if (k::button(ui, tr("Ajouter"), None, true).clicked() || enter) && !self.new_pl_url.trim().is_empty() {
                            let name = if self.new_pl_name.trim().is_empty() { tr("Playlist").into() } else { self.new_pl_name.trim().to_string() };
                            self.cfg.playlists.push(SavedPlaylist { name, url: self.new_pl_url.trim().to_string(), ..Default::default() });
                            self.cfg.save();
                            self.new_pl_name.clear();
                            self.new_pl_url.clear();
                            self.show_add = false;
                        }
                        if k::button(ui, tr("Annuler"), None, false).clicked() {
                            self.show_add = false;
                        }
                    });
                }
                ui.add_space(4.0);

                let bottom_h = 74.0;
                let mut open = None;
                let mut remove = None;
                egui::ScrollArea::vertical()
                    .max_height((ui.available_height() - bottom_h).max(40.0))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (i, p) in self.cfg.playlists.iter().enumerate() {
                            let sel = self.view == View::List && self.selected_nav == p.name;
                            let icon = match self.yt.offline.status(&p.url, &[]) {
                                Status::Running { .. } | Status::Queued => Icon::Download,
                                Status::Saved { .. } => Icon::Check,
                                Status::None => Icon::List,
                            };
                            let r = k::nav_item_tinted(ui, &p.name, Some(icon), sel, Some(k::pl_color(&p.name)));
                            if r.clicked() {
                                open = Some((p.name.clone(), p.url.clone()));
                            }
                            r.context_menu(|ui| {
                                // Deux temps, comme la suppression d'un téléchargement
                                ui.menu_button(tr("Retirer de la liste"), |ui| {
                                    if ui.button(tr("Confirmer ?")).clicked() {
                                        remove = Some(i);
                                        ui.close();
                                    }
                                });
                            });
                        }
                        if self.cfg.playlists.is_empty() {
                            ui.add_space(4.0);
                            ui.label(RichText::new(tr("Importe tes playlists avec ⬇ ou ajoute une URL avec +.")).size(12.0).color(TEXT_FAINT));
                        }
                    });
                if let Some((n, u)) = open {
                    self.open_playlist(ctx, &n, &u);
                }
                if let Some(i) = remove.filter(|i| *i < self.cfg.playlists.len()) {
                    self.cfg.playlists.remove(i);
                    self.cfg.save();
                }

                // Bas : compte + réglages
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    if k::nav_item(ui, tr("Réglages"), Some(Icon::Gear), self.view == View::Settings).clicked() {
                        self.view = View::Settings;
                    }
                    if let Some(info) = self.update.clone() {
                        ui.add_space(2.0);
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), Sense::click());
                        let th = k::theme();
                        let p = ui.painter();
                        p.rect(rect, 8.0, if resp.hovered() { HOVER } else { SURFACE_2 }, Stroke::new(1.0, th.accent.gamma_multiply(0.5)), egui::StrokeKind::Inside);
                        let ic = Rect::from_center_size(egui::pos2(rect.left() + 20.0, rect.center().y), egui::vec2(14.0, 14.0));
                        k::paint_icon_at(p, ic, Icon::Download, th.accent);
                        p.text(egui::pos2(rect.left() + 38.0, rect.center().y - 8.0), egui::Align2::LEFT_CENTER, trf("Version {} disponible", &[&info.version]), k::bold(12.5), TEXT);
                        let sub = if self.updating { tr("Installation…") } else { tr("Cliquer pour mettre à jour") };
                        p.text(egui::pos2(rect.left() + 38.0, rect.center().y + 8.0), egui::Align2::LEFT_CENTER, sub, k::regular(11.5), TEXT_WEAK);
                        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            self.install_update();
                        }
                        ui.add_space(4.0);
                    }
                    let connected = self.connected();
                    let label = if self.login_running { tr("Connexion…") } else if connected { tr("Compte connecté") } else { tr("Se connecter") };
                    let r = k::nav_item(ui, label, Some(Icon::User), false);
                    // Pastille d'état
                    let dot = egui::pos2(r.rect.right() - 14.0, r.rect.center().y);
                    ui.painter().circle_filled(dot, 3.5, if connected { k::SUCCESS } else { TEXT_FAINT });
                    if r.clicked() {
                        if connected {
                            self.view = View::Settings;
                        } else {
                            self.start_login();
                        }
                    }
                });
            });
    }

    // ------------------------------------------------------------------ Accueil

    fn home_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, st: &Shared) {
        // Écoutés récemment : relu quand le titre en cours change, puis une fois 1,5 s après
        // (le lecteur écrit l'historique de son côté, juste après le changement)
        let cur = st.index.and_then(|i| st.queue.get(i)).map_or("", |t| t.id.as_str());
        let changed = UI.with(|u| {
            let mut u = u.borrow_mut();
            let now = Instant::now();
            if u.recent_id != cur {
                u.recent_id = cur.to_string();
                u.recent_due = Some(now + Duration::from_millis(1500));
                ctx.request_repaint_after(Duration::from_millis(1600));
                true
            } else if u.recent_due.is_some_and(|d| d <= now) {
                u.recent_due = None;
                true
            } else {
                // egui oublie le délai dès qu'une autre image passe avant : le redemander
                if let Some(d) = u.recent_due {
                    ctx.request_repaint_after(d - now);
                }
                false
            }
        });
        if self.recent_at.is_none() || (changed && self.demo.is_none()) {
            self.recent = crate::history::load();
            self.recent.truncate(12);
            self.recent_at = Some(std::time::Instant::now());
        }
        let mut find = false;
        let mut import = false;
        let mut open_pl: Option<SavedPlaylist> = None;
        let mut play_recent: Option<usize> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            centered_column(ui, 860.0, 36.0, |ui| {
                ui.label(RichText::new(greeting()).font(k::bold(28.0)).color(TEXT));
                ui.label(RichText::new(tr("Que veux-tu écouter ?")).size(14.0).color(TEXT_WEAK));
                ui.add_space(22.0);

                // En cours : grande carte aux couleurs de la pochette
                if let Some(t) = st.index.and_then(|i| st.queue.get(i)).cloned() {
                    self.now_playing_card(ui, &t, st);
                    ui.add_space(16.0);
                }

                // Rien à montrer encore (ni historique, ni playlist) : de quoi commencer
                if self.recent.is_empty() && self.cfg.playlists.is_empty() {
                    k::card(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(tr("Ta musique apparaîtra ici.")).font(k::bold(14.0)).color(TEXT));
                        ui.label(RichText::new(tr("Cherche un titre ou importe tes playlists pour commencer.")).size(12.5).color(TEXT_WEAK));
                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            find = k::button(ui, tr("Rechercher"), Some(Icon::Search), true).clicked();
                            import = k::button(ui, tr("Importer mes playlists"), Some(Icon::Download), false).clicked();
                        });
                    });
                }

                // Écoutés récemment : rangée de pochettes
                if !self.recent.is_empty() {
                    ui.add_space(14.0);
                    k::section_label(ui, tr("Écoutés récemment"));
                    ui.add_space(8.0);
                    let out = ui
                        .scope(|ui| {
                            // Au survol, la molette verticale fait défiler la rangée ; au bout, egui la rend à la page
                            ui.style_mut().always_scroll_the_only_direction = true;
                            egui::ScrollArea::horizontal().id_salt("recent").scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 14.0;
                                    for i in 0..self.recent.len() {
                                        let t = self.recent[i].clone();
                                        if self.cover_tile(ui, &t).clicked() {
                                            play_recent = Some(i);
                                        }
                                    }
                                });
                            })
                        })
                        .inner;
                    // Fondu à droite tant qu'il reste des pochettes cachées
                    // (inner_rect a une hauteur nulle ici : la hauteur vient du contenu)
                    let view = out.inner_rect;
                    if out.state.clamped_offset().x + view.width() < out.content_size.x - 1.0 {
                        fade_right(ui.painter(), Rect::from_min_size(egui::pos2(view.right() - 48.0, view.top()), egui::vec2(48.0, out.content_size.y)));
                    }
                }

                // Playlists : grille de tuiles colorées
                if !self.cfg.playlists.is_empty() {
                    ui.add_space(30.0);
                    k::section_label(ui, tr("Tes playlists"));
                    ui.add_space(8.0);
                    let cols = ((ui.available_width() + 10.0) / 210.0).floor().max(1.0);
                    let w = ((ui.available_width() - 1.0 - (cols - 1.0) * 10.0) / cols).floor();
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
                        for i in 0..self.cfg.playlists.len() {
                            if self.playlist_tile(ui, w, i).clicked() {
                                open_pl = self.cfg.playlists.get(i).cloned();
                            }
                        }
                    });
                }

                // Raccourcis clavier, discrets, sur une seule ligne : ceux qui ne tiennent pas sont omis
                ui.add_space(30.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(16.0, 8.0);
                    for (keys, what) in [
                        (&["Ctrl", "K"][..], tr("Rechercher")),
                        (&[tr("Espace")][..], tr("Lecture / pause")),
                        (&["Ctrl", "→"][..], tr("Titre suivant")),
                        (&["← →"][..], "± 5 s"),
                        (&["Ctrl", "↑ ↓"][..], tr("Volume")),
                        (&["L"][..], tr("J'aime")),
                        (&["M"][..], tr("Mini-lecteur")),
                    ] {
                        let text = k::truncated(ui, what, k::regular(12.0), TEXT_FAINT, f32::INFINITY);
                        let keys_w: f32 = keys.iter().map(|t| k::truncated(ui, t, k::regular(11.0), TEXT_WEAK, f32::INFINITY).size().x + 14.0).sum();
                        if keys_w + text.size().x > ui.available_width() {
                            break;
                        }
                        ui.allocate_ui_with_layout(egui::vec2(keys_w + text.size().x, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for key in keys {
                                k::kbd(ui, key);
                            }
                            ui.label(text);
                        });
                    }
                });
            });
        });
        if find {
            self.open_palette();
        }
        if import {
            self.import_playlists(ctx);
        }
        if let Some(i) = play_recent {
            let _ = self.tx.send(Cmd::PlayList(self.recent.clone(), i));
        }
        if let Some(p) = open_pl {
            self.open_playlist(ctx, &p.name, &p.url);
        }
    }

    /// Carte « En cours » : pochette, titre, progression et lecture/pause
    fn now_playing_card(&mut self, ui: &mut egui::Ui, t: &Track, st: &Shared) {
        let art = self.thumbs.thumb(&t.id);
        let color = art.as_ref().map(|a| a.color).filter(|_| k::theme().colorful).unwrap_or_else(k::accent);
        // Carte étroite : pochette et bouton réduits, le titre garde sa place
        let (side, gap, right, btn_d, ys) = if ui.available_width() < 400.0 {
            (64.0, 14.0, 70.0, 40.0, [20.0, 30.0, 56.0, 80.0])
        } else {
            (96.0, 20.0, 90.0, 48.0, [30.0, 42.0, 72.0, 102.0])
        };
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), side + 32.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 14.0, k::panel_fill());
        horizontal_gradient(p, rect, color.gamma_multiply(0.42), Color32::TRANSPARENT, 14);
        p.rect_stroke(rect, 14.0, Stroke::new(1.0, color.gamma_multiply(0.35)), egui::StrokeKind::Inside);
        let cover = Rect::from_min_size(rect.min + egui::vec2(16.0, 16.0), egui::vec2(side, side));
        match &art {
            Some(a) => {
                egui::Image::new(&a.tex).corner_radius(10.0).paint_at(ui, cover);
            }
            None => {
                p.rect_filled(cover, 10.0, SURFACE_2);
                k::paint_icon_at(p, cover.shrink((side - 28.0) / 2.0), Icon::Note, TEXT_FAINT);
            }
        }
        let x = cover.right() + gap;
        let text_w = rect.right() - x - right;
        let label = if st.paused { tr("EN PAUSE") } else { tr("EN COURS") };
        let p = ui.painter();
        p.text(egui::pos2(x, rect.top() + ys[0]), egui::Align2::LEFT_CENTER, label, k::bold(11.0), color);
        let g = k::truncated(ui, &t.title, k::bold(20.0), TEXT, text_w);
        ui.painter().galley(egui::pos2(x, rect.top() + ys[1]), g, TEXT);
        let g = k::truncated(ui, &t.artist, k::regular(13.5), TEXT_2, text_w);
        ui.painter().galley(egui::pos2(x, rect.top() + ys[2]), g, TEXT_2);
        // Progression
        if st.dur > 0.0 {
            let bar = Rect::from_min_size(egui::pos2(x, rect.top() + ys[3]), egui::vec2(text_w.min(420.0), 3.0));
            let p = ui.painter();
            p.rect_filled(bar, 2.0, Color32::from_white_alpha(28));
            let frac = (st.pos / st.dur).clamp(0.0, 1.0) as f32;
            p.rect_filled(Rect::from_min_size(bar.min, egui::vec2(bar.width() * frac, 3.0)), 2.0, color);
        }
        let btn = Rect::from_center_size(egui::pos2(rect.right() - right + 16.0 + btn_d / 2.0, rect.center().y), egui::vec2(btn_d, btn_d));
        let b = ui.interact(btn, resp.id.with("play"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let p = ui.painter();
        p.circle_filled(btn.center(), btn_d / 2.0, if b.hovered() { Color32::from_rgb(225, 226, 230) } else { TEXT });
        let inner = btn.shrink(btn_d * 0.323);
        let inner = if st.paused { inner.translate(egui::vec2(1.5, 0.0)) } else { inner };
        k::paint_icon_at(p, inner, if st.paused { Icon::Play } else { Icon::Pause }, Color32::from_rgb(10, 10, 12));
        if b.clicked() {
            let _ = self.tx.send(Cmd::TogglePause);
        }
    }

    /// Tuile pochette + titre + artiste (rangée « Écoutés récemment »)
    fn cover_tile(&mut self, ui: &mut egui::Ui, t: &Track) -> egui::Response {
        const W: f32 = 132.0;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(W, W + 44.0), Sense::click());
        let cover = Rect::from_min_size(rect.min, egui::vec2(W, W));
        let hovered = resp.hovered();
        match self.thumbs.thumb(&t.id) {
            Some(a) => {
                egui::Image::new(&a.tex).corner_radius(10.0).paint_at(ui, cover);
            }
            None => {
                ui.painter().rect_filled(cover, 10.0, SURFACE_2);
                k::paint_icon_at(ui.painter(), cover.shrink(50.0), Icon::Note, TEXT_FAINT);
            }
        }
        let p = ui.painter();
        if hovered {
            p.rect_filled(cover, 10.0, Color32::from_black_alpha(90));
            let c = Rect::from_center_size(cover.right_bottom() - egui::vec2(24.0, 24.0), egui::vec2(34.0, 34.0));
            p.circle_filled(c.center(), 17.0, TEXT);
            k::paint_icon_at(p, c.shrink(11.0).translate(egui::vec2(1.0, 0.0)), Icon::Play, Color32::from_rgb(10, 10, 12));
        }
        let g = k::truncated(ui, &t.title, k::bold(12.5), TEXT, W);
        let cut = g.elided;
        ui.painter().galley(egui::pos2(rect.left(), cover.bottom() + 8.0), g, TEXT);
        let g = k::truncated(ui, &t.artist, k::regular(11.5), TEXT_WEAK, W);
        ui.painter().galley(egui::pos2(rect.left(), cover.bottom() + 26.0), g, TEXT_WEAK);
        let resp = if cut { resp.on_hover_text(&t.title) } else { resp };
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    // ------------------------------------------------------------------ Liste de titres

    fn open_history(&mut self, ctx: &egui::Context) {
        self.load(ctx, tr("Historique"), Source::History);
    }

    /// Champ « Filtrer » affiché : inutile pour les petites listes, sauf s'il est déjà rempli
    fn filter_visible(&self) -> bool {
        self.view == View::List && (self.results.len() > 8 || !self.filter.is_empty())
    }

    fn filter_field(&mut self, ui: &mut egui::Ui, width: f32) {
        let r = ui.add(
            egui::TextEdit::singleline(&mut self.filter)
                .id(egui::Id::unique("list-filter"))
                .hint_text(tr("Filtrer…"))
                .desired_width(width)
                .margin(egui::vec2(8.0, 5.0)),
        );
        // Échap : egui a déjà retiré le focus quand on arrive ici
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.filter.clear();
            ui.ctx().request_repaint(); // la liste de cette image est encore filtrée
        }
    }

    fn list_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, playing: Option<&Track>) {
        // Lignes visibles selon le filtre, numéros et compteurs : recalculés seulement si la liste ou le filtre change
        let (cache, rebuilt) = self.list_cache();
        if rebuilt {
            self.remember_playlist(&cache);
        }
        let searching = self.search.is_some();
        // En-tête : onglets en recherche, et filtre sur sa propre ligne quand la place manque
        let full = ui.max_rect();
        let small = full.width() < 480.0;
        let margin = if small { 16.0 } else { 28.0 };
        let filter_row = full.width() < 760.0 && self.filter_visible();
        // Pochettes de la liste dans l'en-tête (pas pour une recherche, ni quand la place manque)
        let mosaic = !searching && !small && !cache.mosaic.is_empty();
        let title_h = if mosaic { 80.0 } else { 64.0 };
        let header_h = title_h + if searching { 40.0 } else { 0.0 } + if filter_row { 40.0 } else { 0.0 };
        let header = Rect::from_min_size(full.min, egui::vec2(full.width(), header_h));
        // Grande fenêtre : l'en-tête et les lignes tiennent dans une colonne centrée ;
        // la zone de défilement, elle, garde toute la largeur (molette et barre au bord)
        let col = center_x(header, LIST_W + 2.0 * margin);
        let title_rect = Rect::from_min_size(col.min, egui::vec2(col.width(), title_h));
        // Actions qui changent la liste : faites après le dessin (les index calculés plus haut restent valables)
        let mut new_tab = None;
        let mut go_back = false;
        let mut retry = false;
        if let Some(sel) = self.search.as_ref().map(|s| s.tab) {
            let tabs_rect = Rect::from_min_size(egui::pos2(col.left() + margin, title_rect.bottom() - 4.0), egui::vec2(col.width() - 2.0 * margin, 36.0));
            let mut clicked = None;
            ui.scope_builder(egui::UiBuilder::new().max_rect(tabs_rect), |ui| {
                ui.horizontal_centered(|ui| {
                    let opts: Vec<(&str, Option<Icon>)> = SEARCH_TABS.iter().map(|(l, _)| (tr(l), None)).collect();
                    clicked = k::segmented(ui, &opts, sel);
                });
            });
            new_tab = clicked.filter(|i| *i != sel);
        }
        if filter_row {
            let r = Rect::from_min_size(egui::pos2(col.left() + margin, header.bottom() - 42.0), egui::vec2(col.width() - 2.0 * margin, 34.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
                ui.horizontal_centered(|ui| self.filter_field(ui, r.width()));
            });
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(title_rect.shrink2(egui::vec2(margin, 0.0))), |ui| {
            // Boutons d'abord (à droite) : le titre prend la place qui reste
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if cache.shown_tracks > 0 {
                    let label = |l| if small { "" } else { l };
                    let mut play = k::button(ui, label(tr("Tout lire")), Some(Icon::Play), true);
                    let mut mix = k::button(ui, label(tr("Aléatoire")), Some(Icon::Shuffle), false);
                    if small {
                        play = play.on_hover_text(tr("Tout lire"));
                        mix = mix.on_hover_text(tr("Aléatoire"));
                    }
                    if play.clicked() {
                        let _ = self.tx.send(Cmd::PlayList(self.shown_tracks(&cache), 0));
                    }
                    if mix.clicked() {
                        let mut t = self.shown_tracks(&cache);
                        crate::shuffle(&mut t);
                        let _ = self.tx.send(Cmd::PlayList(t, 0));
                        let _ = self.tx.send(Cmd::SetShuffled(true));
                    }
                }
                if !searching {
                    self.offline_buttons(ui, cache.n_tracks, small);
                }
                if self.filter_visible() && !filter_row {
                    ui.add_space(6.0);
                    self.filter_field(ui, 160.0);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if self.back.is_some() {
                        go_back = k::icon_button(ui, Icon::Back, 28.0, TEXT_WEAK).on_hover_text(format!("{} (Alt ←)", tr("Retour"))).clicked();
                    }
                    let busy = self.busy || self.importing;
                    if mosaic {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(56.0, 56.0), Sense::hover());
                        self.mosaic(ui, r, &cache.mosaic, 8);
                        ui.add_space(6.0);
                        // Titre et, dessous, nombre de titres et durée totale
                        let w = (ui.available_width() - if busy { 28.0 } else { 0.0 }).max(40.0);
                        let title = k::truncated(ui, self.list_title(), k::bold(20.0), TEXT, w);
                        let sub = k::truncated(ui, &cache.info(true), k::regular(12.5), TEXT_WEAK, w);
                        let (r, resp) = ui.allocate_exact_size(egui::vec2(title.size().x.max(sub.size().x), 46.0), Sense::hover());
                        if title.elided {
                            resp.on_hover_text(self.list_title());
                        }
                        ui.painter().galley(r.min, title, TEXT);
                        ui.painter().galley(egui::pos2(r.left(), r.top() + 29.0), sub, TEXT_WEAK);
                        if busy {
                            ui.spinner();
                        }
                        return;
                    }
                    let count = (cache.n_tracks > 0).then(|| k::truncated(ui, &cache.info(false), k::regular(12.5), TEXT_WEAK, f32::INFINITY));
                    let reserved = count.as_ref().map_or(0.0, |g| g.size().x + 8.0) + if busy { 28.0 } else { 0.0 };
                    let title = k::truncated(ui, self.list_title(), k::bold(if small { 17.0 } else { 20.0 }), TEXT, ui.available_width() - reserved);
                    let cut = title.elided;
                    let r = ui.label(title);
                    if cut {
                        r.on_hover_text(self.list_title());
                    }
                    if let Some(g) = count {
                        ui.label(g);
                    }
                    if busy {
                        ui.spinner();
                    }
                });
            });
        });
        k::hline(ui, header.bottom(), header.left(), header.right());

        let body = Rect::from_min_max(egui::pos2(header.left(), header.bottom() + 1.0), full.max);
        ui.scope_builder(egui::UiBuilder::new().max_rect(body.shrink2(egui::vec2(16.0, 0.0))), |ui| {
            if self.results.is_empty() {
                ui.add_space(60.0);
                ui.vertical_centered(|ui| {
                    let failed = self.load_error && !self.busy;
                    let msg = if self.busy { tr("Chargement…") } else if failed { tr("Chargement impossible") } else { tr("Rien à afficher ici.") };
                    ui.label(RichText::new(msg).size(14.0).color(TEXT_WEAK));
                    if failed {
                        ui.add_space(8.0);
                        retry = k::button(ui, tr("Réessayer"), None, false).clicked();
                    }
                });
                return;
            }
            // Ligne des colonnes
            ui.add_space(8.0);
            let (cols, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), Sense::hover());
            let cols = center_x(cols, LIST_W + 24.0);
            let narrow = cols.width() < NARROW_ROWS;
            let p = ui.painter();
            if !narrow {
                p.text(egui::pos2(cols.left() + 22.0, cols.center().y), egui::Align2::CENTER_CENTER, "#", k::regular(11.0), TEXT_WEAK);
            }
            p.text(egui::pos2(cols.left() + if narrow { 54.0 } else { 92.0 }, cols.center().y), egui::Align2::LEFT_CENTER, tr("TITRE"), k::bold(10.5), TEXT_WEAK);
            p.text(egui::pos2(cols.right() - if narrow { 40.0 } else { 96.0 }, cols.center().y), egui::Align2::RIGHT_CENTER, tr("DURÉE"), k::bold(10.5), TEXT_WEAK);
            // Même condition que la colonne des lignes ; affiché dès qu'un tempo est connu
            if cols.width() >= 480.0 && !self.bpm.is_empty() && cache.n_tracks > 0 {
                p.text(egui::pos2(cols.right() - 150.0, cols.center().y), egui::Align2::RIGHT_CENTER, "BPM", k::bold(10.5), TEXT_WEAK);
            }
            ui.add_space(2.0);
            if cache.visible.is_empty() {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(tr("Aucun résultat")).size(14.0).color(TEXT_WEAK));
                });
                return;
            }
            self.track_rows(ui, ctx, &cache, playing);
        });
        if go_back {
            self.go_back(ctx);
        } else if let Some(i) = new_tab {
            self.show_search_tab(ctx, i);
        } else if retry {
            self.reload(ctx);
        }
    }

    /// En-tête d'une liste : télécharger, progression, annuler, supprimer
    fn offline_buttons(&mut self, ui: &mut egui::Ui, n_tracks: usize, small: bool) {
        let Some(key) = self.source.as_ref().and_then(crate::offline_key).map(str::to_string) else { return };
        let label = |l: &'static str| if small { "" } else { l };
        let mut start = false;
        let mut acted = false;
        match self.offline_status(ui.ctx(), &key) {
            Status::None if n_tracks > 0 => {
                start = k::button(ui, label(tr("Télécharger")), Some(Icon::Download), false).on_hover_text(tr("Garder pour l'écoute hors ligne")).clicked();
            }
            Status::None => {}
            Status::Queued => {
                if k::button(ui, label(tr("Annuler")), Some(Icon::Close), false).on_hover_text(tr("En attente d'un autre téléchargement")).clicked() {
                    self.yt.offline.cancel(&key);
                    acted = true;
                }
            }
            Status::Running { done, total } => {
                let paused = self.yt.cooldown_left().is_some();
                if k::button(ui, label(tr("Annuler")), Some(Icon::Close), false).on_hover_text(tr("Arrêter le téléchargement")).clicked() {
                    self.yt.offline.cancel(&key);
                    acted = true;
                }
                let text = RichText::new(format!("{done}/{total}")).size(12.5).color(TEXT_WEAK);
                let r = ui.label(text);
                if paused {
                    r.on_hover_text(tr("YouTube demande une pause : le téléchargement reprendra tout seul."));
                }
                ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).desired_width(if small { 40.0 } else { 70.0 }).desired_height(4.0).fill(k::accent()));
            }
            Status::Saved { missing } => {
                let sure = self.offline_delete.as_deref() == Some(key.as_str());
                let text = if sure { tr("Confirmer ?") } else { label(tr("Supprimer")) };
                if k::button(ui, text, Some(Icon::Close), false).on_hover_text(tr("Supprimer le téléchargement")).clicked() {
                    if sure {
                        self.yt.offline.delete(&key);
                        self.offline_delete = None;
                        acted = true;
                    } else {
                        self.offline_delete = Some(key.clone());
                    }
                }
                if missing > 0 {
                    let text = trf("Compléter ({})", &[&missing.to_string()]);
                    start = k::button(ui, if small { "" } else { &text }, Some(Icon::Download), false).on_hover_text(&text).clicked();
                } else {
                    k::paint_icon(ui, Icon::Check, 14.0, k::accent());
                }
            }
        }
        // Mode démo : aucune vraie requête
        if start && self.demo.is_none() {
            let ctx = ui.ctx().clone();
            crate::offline::download(&self.yt, &self.api, &key, self.list_title(), self.tracks_of_results(), move || ctx.request_repaint_after(Duration::from_millis(200)));
            acted = true;
        }
        // L'état vient de changer : on le relit à la prochaine image
        if acted {
            forget_offline_status();
            ui.ctx().request_repaint();
        }
    }

    /// État hors ligne de la liste affichée, relu au plus 5 fois par seconde pendant un téléchargement
    /// et une fois par seconde sinon (le compte des titres manquants se fait sous verrou)
    fn offline_status(&self, ctx: &egui::Context, key: &str) -> Status {
        UI.with(|u| {
            let mut u = u.borrow_mut();
            if let Some((k, at, s)) = &u.offline {
                let moving = matches!(s, Status::Running { .. } | Status::Queued);
                if k == key && at.elapsed() < Duration::from_millis(if moving { 200 } else { 1000 }) {
                    if moving {
                        ctx.request_repaint_after(Duration::from_millis(200));
                    }
                    return copy_status(s);
                }
            }
            // Sans les titres d'abord (aucun clonage) ; le compte des manquants seulement pour une liste gardée
            let mut s = self.yt.offline.status(key, &[]);
            if matches!(s, Status::Saved { .. }) {
                s = self.yt.offline.status(key, &self.tracks_of_results());
            }
            u.offline = Some((key.to_string(), Instant::now(), copy_status(&s)));
            s
        })
    }

    /// Cache de la liste affichée, et vrai s'il vient d'être refait (liste ou filtre changé)
    fn list_cache(&self) -> (Rc<ListCache>, bool) {
        UI.with(|u| {
            let mut u = u.borrow_mut();
            let rebuilt = !u.list.fresh(&self.results, &self.filter);
            if rebuilt {
                u.list = Rc::new(ListCache::build(&self.results, &self.filter));
                u.offline = None;
            }
            (u.list.clone(), rebuilt)
        })
    }

    /// Note les pochettes et le nombre de titres de la playlist enregistrée qu'on vient de charger
    /// (pour sa tuile de l'accueil) : seulement quand la liste change, et écrit seulement si c'est nouveau
    fn remember_playlist(&mut self, c: &ListCache) {
        let Some(Source::Playlist(url)) = &self.source else { return };
        if self.search.is_some() || !self.filter.is_empty() || c.n_tracks == 0 || url.is_empty() || self.demo.is_some() {
            return;
        }
        // Copie hors ligne, peut-être partielle : on attend la réponse de YouTube
        if self.busy || self.load_error {
            return;
        }
        let count = Some(c.n_tracks.min(u32::MAX as usize) as u32);
        let Some(p) = self.cfg.playlists.iter_mut().find(|p| p.url == *url) else { return };
        if p.count != count || p.covers != c.mosaic {
            p.count = count;
            p.covers = c.mosaic.clone();
            self.cfg.save();
        }
    }

    /// Titre de la liste : d'après la source quand elle a un nom traduit (il suit la langue)
    fn list_title(&self) -> &str {
        match self.source {
            Some(Source::Liked) => tr("Titres likés"),
            Some(Source::History) => tr("Historique"),
            _ => &self.results_title,
        }
    }

    /// Titres visibles (filtre appliqué), clonés au clic seulement
    fn shown_tracks(&self, c: &ListCache) -> Vec<Track> {
        c.visible.iter().filter_map(|&i| if let Some(Item::Track(t)) = self.results.get(i) { Some(t.clone()) } else { None }).collect()
    }

    /// Lit la liste affichée à partir de la ligne `ri` de `results` : tout est relu au moment du clic
    fn play_result(&self, ri: usize) {
        if !matches!(self.results.get(ri), Some(Item::Track(_))) {
            return;
        }
        let at = self.results.iter().take(ri).filter(|i| matches!(i, Item::Track(_))).count();
        let _ = self.tx.send(Cmd::PlayList(self.tracks_of_results(), at));
    }

    /// Session présente ? Réponse gardée 1 s (has_cookies lit le disque), relue dès que la connexion démarre ou finit
    fn connected(&self) -> bool {
        UI.with(|u| {
            let mut u = u.borrow_mut();
            match u.cookies {
                Some((at, running, ok)) if running == self.login_running && at.elapsed() < Duration::from_secs(1) => ok,
                _ => {
                    let ok = self.yt.has_cookies();
                    u.cookies = Some((Instant::now(), self.login_running, ok));
                    ok
                }
            }
        })
    }

    fn track_rows(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, cache: &ListCache, playing: Option<&Track>) {
        let visible = &cache.visible;
        let mut play_req: Option<usize> = None;
        let playing_id = playing.map(|t| t.id.as_str());
        let paused = self.shared.lock().unwrap().paused;
        let row_h = 48.0;
        // Liste étroite : ni numéro, ni tempo, ni bouton « file » (il reste dans le clic droit)
        let row_w = ui.available_width().min(LIST_W + 24.0);
        let narrow = row_w < NARROW_ROWS;
        let show_bpm = row_w >= 480.0;
        let thumb_x = if narrow { 8.0 } else { 44.0 };
        let mut open: Option<(String, String)> = None;
        let mut like: Option<Track> = None;
        let mut artist_req: Option<String> = None;
        let mut add_req: Option<(Track, Option<SavedPlaylist>)> = None;
        let mut queued = false;
        let bpm = self.bpm.clone();
        // Chaque liste (et onglet de recherche) garde sa position de défilement
        let scroll_id = (self.selected_nav.clone(), self.search.as_ref().map(|s| s.tab));
        let (results, tx, thumbs, liked, playlists) = (&self.results, &self.tx, &mut self.thumbs, &self.liked, &self.cfg.playlists);

        egui::ScrollArea::vertical().id_salt(scroll_id).auto_shrink([false, false]).show_rows(ui, row_h, visible.len(), |ui, range| {
            for ri in range.filter_map(|k| visible.get(k).copied()) {
                let Some(item) = results.get(ri) else { continue };
                // Identité = le titre, pas la position : un menu ou un clic ne peut pas passer à un autre titre
                let key = item_key(item);
                let (_, slot) = ui.allocate_space(egui::vec2(ui.available_width(), row_h));
                let rect = center_x(slot, LIST_W + 24.0);
                let resp = ui.interact(rect, ui.scope_id().with(("row", ri, key)), Sense::click());
                let hovered = resp.hovered();
                match item {
                    Item::Track(t) => {
                        let cur = playing_id == Some(t.id.as_str());
                        if cur {
                            ui.painter().rect_filled(rect, 6.0, k::selected_fill());
                        } else if hovered {
                            ui.painter().rect_filled(rect, 6.0, HOVER);
                        }
                        let p = ui.painter().clone();
                        let cy = rect.center().y;
                        // Numéro, ou égaliseur pour le titre en cours
                        let num = Rect::from_center_size(egui::pos2(rect.left() + 22.0, cy), egui::vec2(12.0, 12.0));
                        if narrow {
                            // pas de colonne numéro : la couleur du titre suffit
                        } else if cur && !paused {
                            k::paint_icon_at(&p, num, Icon::Bars, k::accent());
                            ctx.request_repaint_after(Duration::from_millis(70));
                        } else if hovered {
                            k::paint_icon_at(&p, num.shrink(1.0), Icon::Play, TEXT);
                        } else {
                            p.text(num.center(), egui::Align2::CENTER_CENTER, format!("{}", cache.track_idx.get(ri).copied().unwrap_or(ri) + 1), k::regular(12.0), if cur { k::accent() } else { TEXT_WEAK });
                        }
                        // Vignette
                        let th = Rect::from_min_size(egui::pos2(rect.left() + thumb_x, cy - 17.0), egui::vec2(34.0, 34.0));
                        let art = thumbs.thumb(&t.id);
                        let a = thumb_alpha(ctx, &t.id, art.is_some());
                        if a < 255 {
                            p.rect_filled(th, 4.0, SURFACE_2);
                        }
                        if let Some(art) = art {
                            egui::Image::new(&art.tex).corner_radius(4.0).tint(Color32::from_white_alpha(a)).paint_at(ui, th);
                        }
                        // Titre + artiste
                        let tx0 = th.right() + 12.0;
                        let text_w = rect.right() - if narrow { 84.0 } else if show_bpm { 180.0 } else { 146.0 } - tx0;
                        let g1 = k::truncated(ui, &t.title, k::regular(13.0), if cur { k::accent() } else { TEXT }, text_w);
                        let g2 = k::truncated(ui, &t.artist, k::regular(12.0), TEXT_WEAK, text_w);
                        if g1.elided {
                            resp.clone().on_hover_text(&t.title);
                        }
                        p.galley(egui::pos2(tx0, cy - 16.0), g1, TEXT);
                        // Artiste cliquable : ouvre sa page
                        let ar_rect = Rect::from_min_size(egui::pos2(tx0, cy + 1.0), g2.size());
                        let arr = ui.interact(ar_rect, ui.scope_id().with(("artist", ri, key)), Sense::click());
                        let ac = if arr.hovered() { TEXT } else { TEXT_WEAK };
                        if arr.hovered() {
                            p.hline(ar_rect.x_range(), ar_rect.bottom(), Stroke::new(1.0, TEXT_WEAK));
                        }
                        p.galley(egui::pos2(tx0, cy + 1.0), g2, ac);
                        let artist_click = arr.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
                        if artist_click {
                            artist_req = Some(t.artist.clone());
                        }
                        // Durée
                        if let Some(d) = t.duration {
                            p.text(egui::pos2(rect.right() - if narrow { 40.0 } else { 96.0 }, cy), egui::Align2::RIGHT_CENTER, crate::fmt_time(d), k::regular(12.0), TEXT_WEAK);
                        }
                        // Tempo, une fois le titre analysé
                        if let Some(b) = bpm.get(&t.id).filter(|_| show_bpm) {
                            p.text(egui::pos2(rect.right() - 150.0, cy), egui::Align2::RIGHT_CENTER, format!("{:.0}", b), k::regular(11.0), TEXT_FAINT);
                        }
                        // Actions au survol
                        let mut acted = false;
                        let is_liked = liked.contains(&t.id);
                        if hovered || cur || is_liked {
                            let heart_r = Rect::from_center_size(egui::pos2(rect.right() - if narrow { 20.0 } else { 58.0 }, cy), egui::vec2(26.0, 26.0));
                            let hr = ui.interact(heart_r, ui.scope_id().with(("heart", ri, key)), Sense::click());
                            if hr.hovered() {
                                p.rect_filled(heart_r, 6.0, SELECTED);
                            }
                            k::paint_icon_at(&p, heart_r.shrink(7.0), if is_liked { Icon::HeartFill } else { Icon::Heart }, if is_liked { k::accent() } else { TEXT_WEAK });
                            if hr.on_hover_text(if is_liked { tr("Retirer des titres likés") } else { tr("J'aime") }).clicked() {
                                like = Some(t.clone());
                                acted = true;
                            }
                        }
                        if (hovered || cur) && !narrow {
                            let add_r = Rect::from_center_size(egui::pos2(rect.right() - 26.0, cy), egui::vec2(26.0, 26.0));
                            let ar = ui.interact(add_r, ui.scope_id().with(("add", ri, key)), Sense::click());
                            if ar.hovered() {
                                p.rect_filled(add_r, 6.0, SELECTED);
                            }
                            k::paint_icon_at(&p, add_r.shrink(7.0), Icon::Queue, TEXT_WEAK);
                            if ar.on_hover_text(tr("Ajouter à la file")).clicked() {
                                let _ = tx.send(Cmd::Enqueue(t.clone()));
                                queued = true;
                                acted = true;
                            }
                        }
                        if !acted && !artist_click && resp.clicked() {
                            play_req = Some(ri);
                        }
                        resp.context_menu(|ui| {
                            if ui.button(tr("Lire ensuite")).clicked() {
                                let _ = tx.send(Cmd::PlayNext(t.clone()));
                                queued = true;
                                ui.close();
                            }
                            if ui.button(tr("Ajouter à la file")).clicked() {
                                let _ = tx.send(Cmd::Enqueue(t.clone()));
                                queued = true;
                                ui.close();
                            }
                            if ui.button(tr("Lancer une radio")).clicked() {
                                let _ = tx.send(Cmd::Radio(t.clone()));
                                ui.close();
                            }
                            ui.menu_button(tr("Ajouter à une playlist"), |ui| {
                                for p in playlists {
                                    if ui.button(&p.name).clicked() {
                                        add_req = Some((t.clone(), Some(p.clone())));
                                        ui.close();
                                    }
                                }
                                ui.separator();
                                if ui.button(tr("Nouvelle playlist…")).clicked() {
                                    add_req = Some((t.clone(), None));
                                    ui.close();
                                }
                            });
                            if ui.button(tr("Voir l'artiste")).clicked() {
                                artist_req = Some(t.artist.clone());
                                ui.close();
                            }
                        });
                    }
                    Item::Playlist { title, url, subtitle, thumb } => {
                        if hovered {
                            ui.painter().rect_filled(rect, 6.0, HOVER);
                        }
                        let ic = Rect::from_min_size(egui::pos2(rect.left() + thumb_x, rect.center().y - 17.0), egui::vec2(34.0, 34.0));
                        let artist = url.starts_with("ytm:artist:") || url.contains("/channel/");
                        let radius = if artist { 17.0 } else { 4.0 };
                        match thumb.as_deref().and_then(|u| thumbs.thumb_url(u)) {
                            Some(a) => {
                                egui::Image::new(&a.tex).corner_radius(radius).paint_at(ui, ic);
                            }
                            None => {
                                let col = if k::theme().colorful { k::pl_color(title) } else { TEXT_WEAK };
                                ui.painter().rect_filled(ic, radius, col.gamma_multiply(0.16));
                                k::paint_icon_at(ui.painter(), ic.shrink(10.0), if artist { Icon::User } else { Icon::List }, col);
                            }
                        }
                        let w = rect.right() - ic.right() - if narrow { 24.0 } else { 140.0 };
                        let g1 = k::truncated(ui, title, k::regular(13.0), TEXT, w);
                        if subtitle.is_empty() {
                            ui.painter().galley(egui::pos2(ic.right() + 12.0, rect.center().y - g1.size().y / 2.0), g1, TEXT);
                        } else {
                            let g2 = k::truncated(ui, subtitle, k::regular(12.0), TEXT_WEAK, w);
                            ui.painter().galley(egui::pos2(ic.right() + 12.0, rect.center().y - 16.0), g1, TEXT);
                            ui.painter().galley(egui::pos2(ic.right() + 12.0, rect.center().y + 1.0), g2, TEXT_WEAK);
                        }
                        if resp.clicked() {
                            open = Some((title.clone(), url.clone()));
                        }
                    }
                }
            }
        });
        if let Some(ri) = play_req {
            self.play_result(ri);
        }
        if queued {
            self.toast(tr("Ajouté à la file"), ToastKind::Success);
        }
        if let Some(t) = like {
            self.toggle_like(&t);
        }
        if let Some((t, u)) = open {
            self.open_from_list(|s| s.open_playlist(ctx, &t, &u));
        }
        if let Some(a) = artist_req {
            self.open_from_list(|s| s.open_artist(ctx, &a));
        }
        match add_req {
            Some((t, Some(p))) => self.add_to_playlist(&t, &p),
            Some((t, None)) => {
                self.new_pl_name.clear();
                self.create_for = Some(t);
            }
            None => {}
        }
    }

    /// Fenêtre « Nouvelle playlist » (depuis « Ajouter à… » d'un titre)
    pub fn create_playlist_window(&mut self, ctx: &egui::Context) {
        let Some(t) = self.create_for.clone() else { return };
        let mut done: Option<bool> = None;
        egui::Modal::new(egui::Id::unique("new-playlist"))
            .backdrop_color(Color32::from_black_alpha(150))
            .frame(
                egui::Frame::new()
                    .fill(SURFACE_2)
                    .stroke(Stroke::new(1.0, k::BORDER_STRONG))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(RichText::new(tr("Nouvelle playlist")).font(k::bold(17.0)).color(TEXT));
                ui.add_space(4.0);
                ui.label(RichText::new(trf("Avec « {} ». Elle sera privée sur ton compte YouTube.", &[&t.title])).size(12.5).color(TEXT_WEAK));
                ui.add_space(12.0);
                let r = ui.add(egui::TextEdit::singleline(&mut self.new_pl_name).hint_text(tr("Nom de la playlist")).desired_width(f32::INFINITY));
                if self.new_pl_name.is_empty() && !r.has_focus() {
                    r.request_focus();
                }
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    done = Some(true);
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if k::button(ui, tr("Créer"), None, true).clicked() {
                        done = Some(true);
                    }
                    if k::button(ui, tr("Annuler"), None, false).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        done = Some(false);
                    }
                });
            });
        match done {
            Some(true) if !self.new_pl_name.trim().is_empty() => {
                let name = self.new_pl_name.clone();
                self.create_playlist(&name, Some(&t));
                self.new_pl_name.clear();
                self.create_for = None;
            }
            Some(false) => self.create_for = None,
            _ => {}
        }
    }

    /// Page d'un artiste
    pub fn open_artist(&mut self, ctx: &egui::Context, artist: &str) {
        // « A, B & C » : seul le premier artiste compte
        let name = artist.split([',', '&']).next().unwrap_or(artist).trim().to_string();
        if name.is_empty() {
            return;
        }
        self.load(ctx, &name, Source::Artist(name.clone()));
    }

    // ------------------------------------------------------------------ File d'attente

    /// Panneau des paroles du titre en cours
    fn lyrics_panel(&mut self, ui: &mut egui::Ui, playing: Option<&Track>) {
        // Nouveau titre : on charge ses paroles
        if let Some(t) = playing {
            if self.lyrics.as_ref().is_none_or(|(id, _)| *id != t.id) {
                self.lyrics = Some((t.id.clone(), None));
                let (api, tx, id, ctx) = (self.api.clone(), self.job_tx.clone(), t.id.clone(), ui.ctx().clone());
                std::thread::spawn(move || {
                    let r = api.lyrics(&id);
                    let _ = tx.send(crate::Job::Lyrics(id, r));
                    ctx.request_repaint();
                });
            }
        }
        side_panel(ui, "lyrics", 320.0, 260.0, 480.0)
            .show_separator_line(true)
            .frame(egui::Frame::new().fill(k::panel_fill()).inner_margin(Margin { left: 16, right: 12, top: 14, bottom: 10 }))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr("Paroles")).font(k::bold(13.5)).color(TEXT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if k::icon_button(ui, Icon::Close, 22.0, TEXT_WEAK).on_hover_text(tr("Fermer")).clicked() {
                            self.show_lyrics = false;
                        }
                    });
                });
                ui.add_space(10.0);
                let msg = |ui: &mut egui::Ui, m: &str| {
                    ui.add_space(20.0);
                    ui.vertical_centered(|ui| ui.label(RichText::new(m).color(TEXT_FAINT)));
                };
                if playing.is_none() {
                    msg(ui, tr("Rien en lecture"));
                    return;
                }
                match self.lyrics.as_ref().and_then(|(_, s)| s.as_ref()) {
                    None => msg(ui, tr("Chargement…")),
                    Some(Err(_)) => msg(ui, tr("Paroles indisponibles pour le moment.")),
                    Some(Ok(None)) => msg(ui, tr("Pas de paroles pour ce titre.")),
                    Some(Ok(Some((text, source)))) => {
                        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(text).size(14.5).line_height(Some(24.0)).color(TEXT_2)).wrap());
                            if !source.is_empty() {
                                ui.add_space(16.0);
                                ui.label(RichText::new(source).size(11.0).color(TEXT_FAINT));
                            }
                            ui.add_space(20.0);
                        });
                    }
                }
            });
    }

    fn queue_panel(&mut self, ui: &mut egui::Ui, st: &Shared) {
        side_panel(ui, "queue", 300.0, 240.0, 440.0)
            .show_separator_line(true)
            .frame(egui::Frame::new().fill(k::panel_fill()).inner_margin(Margin { left: 10, right: 10, top: 14, bottom: 10 }))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new(tr("À suivre")).font(k::bold(13.5)).color(TEXT));
                    // Sans titre en cours, le nombre reste ici ; sinon il est sous « Ensuite »
                    if st.index.is_none() && !st.queue.is_empty() {
                        ui.label(RichText::new(st.queue.len().to_string()).size(12.0).color(TEXT_FAINT));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if k::icon_button(ui, Icon::Close, 22.0, TEXT_WEAK).on_hover_text(tr("Masquer la file")).clicked() {
                            self.cfg.show_queue = false;
                            self.cfg.save();
                        }
                    });
                });
                ui.add_space(8.0);
                if st.queue.is_empty() {
                    ui.add_space(20.0);
                    ui.vertical_centered(|ui| ui.label(RichText::new(tr("La file est vide.")).color(TEXT_FAINT)));
                    return;
                }
                let (tx, thumbs) = (&self.tx, &mut self.thumbs);
                let c = st.index.filter(|&i| i < st.queue.len());
                let start = c.unwrap_or(0).saturating_sub(1);
                let row_h = 44.0;
                // Titres à venir : ceux d'après le titre en cours (les titres déjà passés ne comptent pas)
                let n_next = c.map_or(0, |c| st.queue.len() - c - 1);
                // Intertitres « En cours » et « Ensuite », seulement quand un titre est en cours
                let (h1, h2) = if c.is_some() { (22.0, if n_next > 0 { 28.0 } else { 0.0 }) } else { (0.0, 0.0) };
                let top_of = |i: usize| {
                    i.saturating_sub(start) as f32 * row_h + if c.is_some_and(|c| i >= c) { h1 } else { 0.0 } + if c.is_some_and(|c| i > c) { h2 } else { 0.0 }
                };
                let total_h = st.queue.len().saturating_sub(start) as f32 * row_h + h1 + h2;
                let next_info = c.filter(|_| n_next > 0).map(|c| {
                    let (secs, missing) = queue_rest(&st.queue, c);
                    let mut s = tracks_label(n_next);
                    if let Some(d) = total_label(secs, missing, n_next) {
                        s += " · ";
                        s += &d;
                    }
                    s
                });
                let mut drag = self.queue_drag.filter(|(from, _)| st.queue.get(*from).is_some_and(|t| t.id == self.queue_drag_id));
                // Hauteurs inégales (intertitres) : on place nous-mêmes les lignes visibles, comme le fait show_rows
                egui::ScrollArea::vertical().auto_shrink([false, false]).show_viewport(ui, |ui, vp| {
                    let (_, content) = ui.allocate_space(egui::vec2(ui.available_width(), total_h));
                    let first = start + ((vp.min.y - h1 - h2) / row_h).floor().max(0.0) as usize;
                    let last = (start + (vp.max.y / row_h).ceil().max(0.0) as usize + 1).min(st.queue.len());
                    if let Some(c) = c {
                        let p = ui.painter();
                        let y = content.top() + top_of(c) - h1 / 2.0 - 1.0;
                        p.text(egui::pos2(content.left() + 6.0, y), egui::Align2::LEFT_CENTER, if st.paused { tr("EN PAUSE") } else { tr("EN COURS") }, k::bold(10.5), TEXT_FAINT);
                        if let Some(info) = &next_info {
                            let y = content.top() + top_of(c + 1) - h2 / 2.0 + 2.0;
                            p.text(egui::pos2(content.left() + 6.0, y), egui::Align2::LEFT_CENTER, tr("ENSUITE"), k::bold(10.5), TEXT_FAINT);
                            p.text(egui::pos2(content.right() - 6.0, y), egui::Align2::RIGHT_CENTER, info, k::regular(11.0), TEXT_WEAK);
                        }
                    }
                    for i in first..last {
                        let Some(t) = st.queue.get(i) else { continue };
                        let cur = c == Some(i);
                        let past = c.is_some_and(|c| i < c);
                        let rect = Rect::from_min_size(egui::pos2(content.left(), content.top() + top_of(i)), egui::vec2(content.width(), row_h));
                        let resp = ui.interact(rect, ui.scope_id().with(("queue", i, &t.id)), Sense::click_and_drag());
                        // Glisser-déposer : on note le titre attrapé et la ligne survolée
                        if resp.drag_started() {
                            drag = Some((i, i));
                            self.queue_drag_id = t.id.clone();
                        }
                        if let (Some((from, _)), Some(p)) = (drag, ui.ctx().pointer_interact_pos()) {
                            // L'intertitre au-dessus d'une ligne compte avec elle : pas de trou sans repère
                            let above = if cur { h1 } else if c.is_some_and(|c| i == c + 1) { h2 } else { 0.0 };
                            if p.y >= rect.top() - above && p.y < rect.bottom() {
                                drag = Some((from, i));
                                let y = if i > from { rect.bottom() } else { rect.top() };
                                if i != from {
                                    ui.painter().hline(rect.x_range(), y, Stroke::new(2.0, k::accent()));
                                }
                            }
                        }
                        if drag.is_some_and(|(from, _)| from == i) {
                            ui.painter().rect_filled(rect, 6.0, HOVER);
                        } else if cur {
                            ui.painter().rect_filled(rect, 6.0, k::selected_fill());
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 6.0, HOVER);
                        }
                        let alpha = if past { 0.45 } else { 1.0 };
                        let th = Rect::from_min_size(egui::pos2(rect.left() + 6.0, rect.center().y - 15.0), egui::vec2(30.0, 30.0));
                        let art = thumbs.thumb(&t.id);
                        let a = thumb_alpha(ui.ctx(), &t.id, art.is_some());
                        if a < 255 {
                            ui.painter().rect_filled(th, 4.0, SURFACE_2);
                        }
                        if let Some(art) = art {
                            egui::Image::new(&art.tex).corner_radius(4.0).tint(Color32::from_white_alpha((alpha * a as f32) as u8)).paint_at(ui, th);
                        }
                        // Titres suivants : petit voyant de préchargement à droite
                        let pre = c.and_then(|c| (i > c).then(|| st.preload.get(i - c - 1)).flatten()).copied();
                        // Durée des titres à venir, tant que le panneau n'est pas au plus étroit
                        let dur = t.duration.filter(|_| c.is_some_and(|c| i > c) && rect.width() >= 240.0);
                        let w = rect.right() - th.right() - if pre.is_some() { 30.0 } else { 18.0 } - if dur.is_some() { 34.0 } else { 0.0 };
                        if let Some(s) = pre {
                            preload_dot(ui, egui::pos2(rect.right() - 12.0, rect.center().y), 2.5, s);
                        }
                        if let Some(d) = dur {
                            let x = rect.right() - if pre.is_some() { 24.0 } else { 10.0 };
                            ui.painter().text(egui::pos2(x, rect.center().y), egui::Align2::RIGHT_CENTER, crate::fmt_time(d), k::regular(11.0), TEXT_WEAK);
                        }
                        let g1 = k::truncated(ui, &t.title, k::regular(12.5), (if cur { k::accent() } else { TEXT }).gamma_multiply(alpha), w);
                        let g2 = k::truncated(ui, &t.artist, k::regular(11.5), TEXT_WEAK.gamma_multiply(alpha), w);
                        if g1.elided && drag.is_none() {
                            resp.clone().on_hover_text(&t.title);
                        }
                        ui.painter().galley(egui::pos2(th.right() + 10.0, rect.center().y - 15.0), g1, TEXT);
                        ui.painter().galley(egui::pos2(th.right() + 10.0, rect.center().y + 1.0), g2, TEXT);
                        if resp.clicked() {
                            let _ = tx.send(Cmd::JumpTo(i));
                        }
                        resp.context_menu(|ui| {
                            if ui.button(tr("Retirer de la file")).clicked() {
                                let _ = tx.send(Cmd::RemoveAt(i));
                                ui.close();
                            }
                        });
                    }
                    // Glisser près du haut ou du bas : la file défile toute seule (redessin seulement pendant le geste)
                    if let (Some(_), Some(p)) = (drag, ui.ctx().pointer_interact_pos()) {
                        let view = ui.clip_rect();
                        let dir = if p.y < view.top() + 30.0 { 1.0 } else if p.y > view.bottom() - 30.0 { -1.0 } else { 0.0 };
                        if dir != 0.0 {
                            ui.scroll_with_delta(egui::vec2(0.0, dir * 520.0 * ui.input(|i| i.stable_dt).min(0.05)));
                            ui.ctx().request_repaint();
                        }
                    }
                });
                // Lâché : on déplace le titre
                if let Some((from, to)) = drag {
                    if ui.input(|inp| inp.pointer.any_released()) {
                        if from != to {
                            let _ = tx.send(Cmd::Move(from, to));
                        }
                        drag = None;
                    }
                }
                self.queue_drag = drag;
            });
    }

    // ------------------------------------------------------------------ Lecteur

    fn player_bar(&mut self, ui: &mut egui::Ui, st: &Shared, cur: Option<&Track>) {
        let mut artist_req: Option<String> = None;
        egui::Panel::bottom("player")
            .exact_size(PLAYER_H)
            .show_separator_line(true)
            .frame(egui::Frame::new().fill(k::panel_fill()).inner_margin(Margin::symmetric(16, 0)))
            .show(ui, |ui| {
                let full = ui.max_rect();
                let w = full.width();
                let left = Rect::from_min_max(full.min, egui::pos2(full.left() + (w * 0.3).min(380.0), full.bottom()));
                // À droite : la place des commandes, moins nombreuses quand la fenêtre est étroite
                let win_w = ui.ctx().content_rect().width();
                let (end_label, end_menu) = (win_w >= 1150.0, win_w < 1020.0);
                // Fenêtre étroite : le temps restant du minuteur passe dans l'infobulle de la lune
                let sleep_txt = st.sleep.map(|left| if left < 0.0 { tr("fin du titre").to_string() } else { format!("{} min", (left / 60.0).ceil() as u32) });
                let sleep_shown = sleep_txt.is_some() && !end_menu;
                // (hors fenêtre étroite : 18 px de plus pour les deux filets entre les groupes)
                let right_w = if end_menu { 310.0 } else if end_label { 528.0 } else { 448.0 } + if sleep_shown { 70.0 } else { 0.0 };
                let right = Rect::from_min_max(egui::pos2(full.right() - right_w, full.top()), full.max);
                let center = Rect::from_min_max(egui::pos2(left.right() + 16.0, full.top()), egui::pos2(right.left() - 16.0, full.bottom()));

                // Pochette + titre + actions
                ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
                    ui.horizontal_centered(|ui| match cur {
                        Some(t) => {
                            let (r, _) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), Sense::hover());
                            match self.thumbs.thumb(&t.id) {
                                Some(a) => egui::Image::new(&a.tex).corner_radius(6.0).paint_at(ui, r),
                                None => {
                                    ui.painter().rect_filled(r, 6.0, SURFACE_2);
                                }
                            }
                            ui.add_space(4.0);
                            let text_w = (ui.available_width() - 70.0).max(40.0);
                            ui.vertical(|ui| {
                                ui.set_width(text_w);
                                ui.add_space(19.0);
                                ui.add(egui::Label::new(RichText::new(&t.title).font(k::bold(13.0)).color(TEXT)).truncate());
                                let a = ui.add(egui::Label::new(RichText::new(&t.artist).size(12.0).color(TEXT_WEAK)).truncate().sense(Sense::click()));
                                // Tempo à la suite de l'artiste, seulement s'il reste de la place (l'artiste passe d'abord)
                                if let Some(b) = st.bpm.get(&t.id) {
                                    let g = k::truncated(ui, &format!("  ·  {b:.0} BPM"), k::regular(11.0), TEXT_FAINT, f32::INFINITY);
                                    if a.rect.width() + g.size().x <= text_w {
                                        ui.painter().galley(egui::pos2(a.rect.right(), a.rect.center().y - g.size().y / 2.0), g, TEXT_FAINT);
                                    }
                                }
                                if a.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Voir l'artiste")).clicked() {
                                    artist_req = Some(t.artist.clone());
                                }
                            });
                            let liked = self.liked.contains(&t.id);
                            let r = k::icon_button(ui, if liked { Icon::HeartFill } else { Icon::Heart }, 28.0, if liked { k::accent() } else { TEXT_WEAK });
                            if r.on_hover_text(if liked { tr("Retirer des titres likés") } else { tr("J'aime") }).clicked() {
                                self.toggle_like(t);
                            }
                            let add = k::icon_button(ui, Icon::Plus, 28.0, TEXT_WEAK).on_hover_text(tr("Ajouter à une playlist"));
                            let mut chosen = None;
                            let mut new_for: Option<Track> = None;
                            egui::Popup::menu(&add).show(|ui| {
                                ui.set_min_width(200.0);
                                ui.label(RichText::new(tr("Ajouter à…")).size(11.5).color(TEXT_FAINT));
                                for p in &self.cfg.playlists {
                                    if ui.button(&p.name).clicked() {
                                        chosen = Some(p.clone());
                                    }
                                }
                                if self.cfg.playlists.is_empty() {
                                    ui.label(RichText::new(tr("Aucune playlist enregistrée")).color(TEXT_WEAK));
                                }
                                ui.separator();
                                if ui.button(tr("Nouvelle playlist…")).clicked() {
                                    new_for = Some(t.clone());
                                }
                            });
                            if let Some(p) = chosen {
                                self.add_to_playlist(t, &p);
                            }
                            if let Some(t) = new_for {
                                self.new_pl_name.clear();
                                self.create_for = Some(t);
                            }
                        }
                        None => {
                            let (r, _) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), Sense::hover());
                            ui.painter().rect_filled(r, 6.0, SURFACE_2);
                            ui.label(RichText::new(tr("Rien en lecture")).color(TEXT_FAINT));
                        }
                    });
                });

                // Commandes + progression
                ui.scope_builder(egui::UiBuilder::new().max_rect(center), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(7.0);
                        ui.horizontal(|ui| {
                            let total = 28.0 * 2.0 + 34.0 + 2.0 * 14.0;
                            ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
                            ui.spacing_mut().item_spacing.x = 14.0;
                            if k::icon_button(ui, Icon::Prev, 28.0, TEXT_2).on_hover_text(format!("{} (Ctrl ←)", tr("Titre précédent"))).clicked() {
                                let _ = self.tx.send(Cmd::Prev);
                            }
                            let on = cur.is_some() && !st.paused;
                            let tip = format!("{} ({})", if on { tr("Pause") } else { tr("Lecture") }, tr("Espace"));
                            if k::play_button(ui, on, 34.0).on_hover_text(tip).clicked() {
                                let _ = self.tx.send(Cmd::TogglePause);
                            }
                            let next = k::icon_button(ui, Icon::Next, 28.0, TEXT_2);
                            // Voyant discret : un point par titre suivant (plein = prêt, pulsé = en cours)
                            if !st.preload.is_empty() {
                                let n = st.preload.len() as f32;
                                let y = next.rect.bottom() + 1.0;
                                let x0 = next.rect.center().x - (n - 1.0) * 3.0;
                                for (k, s) in st.preload.iter().enumerate() {
                                    preload_dot(ui, egui::pos2(x0 + k as f32 * 6.0, y), 1.6, *s);
                                }
                            }
                            let ready = st.preload.iter().filter(|s| **s == 2).count();
                            let mut tip = format!("{} (Ctrl →)", tr("Titre suivant"));
                            if !st.preload.is_empty() {
                                tip += &format!("\n{}", trf("Préchargés : {}/{}", &[&ready.to_string(), &st.preload.len().to_string()]));
                            }
                            if next.on_hover_text(tip).clicked() {
                                let _ = self.tx.send(Cmd::Next);
                            }
                            if st.loading {
                                ui.spinner();
                            }
                        });
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            let pos = self.seek_drag.unwrap_or(st.pos);
                            ui.add_sized([40.0, 14.0], egui::Label::new(RichText::new(crate::fmt_time(pos)).size(11.0).color(TEXT_FAINT)));
                            // Temps, barre, temps : symétrique, donc centré sous le bouton lecture
                            let width = (ui.available_width() - 48.0).max(40.0);
                            let frac = if st.dur > 0.0 { (pos / st.dur) as f32 } else { 0.0 };
                            let (resp, new) = k::slider_bar_themed(ui, frac, width);
                            if resp.dragged() || resp.drag_started() {
                                self.seek_drag = Some(new as f64 * st.dur);
                            }
                            if resp.drag_stopped() || (resp.clicked() && st.dur > 0.0) {
                                let _ = self.tx.send(Cmd::Seek(new as f64 * st.dur));
                                self.seek_drag = None;
                            }
                            ui.add_sized([40.0, 14.0], egui::Label::new(RichText::new(crate::fmt_time(st.dur)).size(11.0).color(TEXT_FAINT)));
                        });
                    });
                });

                // Fin de file, file d'attente, volume
                ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (resp, new) = k::slider_bar(ui, self.cfg.volume, 88.0, TEXT);
                        if resp.dragged() || resp.clicked() {
                            self.cfg.volume = new;
                            let _ = self.tx.send(Cmd::SetVolume(new));
                        }
                        // Molette sur le volume : ±5 % par cran
                        if resp.hovered() {
                            let dy: f32 = ui.input(|i| {
                                i.raw.events.iter().map(|e| if let egui::Event::MouseWheel { delta, .. } = e { delta.y } else { 0.0 }).sum()
                            });
                            if dy != 0.0 {
                                self.cfg.volume = (self.cfg.volume + dy.signum() * 0.05).clamp(0.0, 1.0);
                                let _ = self.tx.send(Cmd::SetVolume(self.cfg.volume));
                                self.cfg.save();
                            }
                        }
                        k::paint_icon(ui, Icon::Volume, 15.0, TEXT_2);
                        // Trois groupes séparés par un filet : volume, panneaux, fin de file
                        if end_menu {
                            ui.add_space(10.0);
                        } else {
                            k::vsep(ui);
                        }
                        let q = k::icon_toggle(ui, Icon::Queue, 28.0, self.cfg.show_queue && !self.show_lyrics);
                        if q.on_hover_text(tr("File d'attente")).clicked() {
                            if self.show_lyrics {
                                self.show_lyrics = false;
                                self.cfg.show_queue = true;
                            } else {
                                self.cfg.show_queue = !self.cfg.show_queue;
                            }
                            self.cfg.save();
                        }
                        let ly = k::icon_toggle(ui, Icon::Lyrics, 28.0, self.show_lyrics);
                        if ly.on_hover_text(tr("Paroles")).clicked() {
                            self.show_lyrics = !self.show_lyrics;
                        }
                        let mp = k::icon_toggle(ui, Icon::Mini, 28.0, self.mini);
                        if mp.on_hover_text(tr("Mini-lecteur (M)")).clicked() {
                            self.mini = !self.mini;
                        }
                        // Minuteur de mise en veille (temps restant affiché à côté quand il est actif)
                        let moon = k::icon_button(ui, Icon::Moon, 28.0, if st.sleep.is_some() { k::accent() } else { TEXT_2 });
                        let moon = match &sleep_txt {
                            Some(t) => moon.on_hover_text(format!("{} : {t}", tr("Minuteur de mise en veille"))),
                            None => moon.on_hover_text(tr("Minuteur de mise en veille")),
                        };
                        egui::Popup::menu(&moon).show(|ui| {
                            ui.set_min_width(180.0);
                            ui.label(RichText::new(tr("Arrêter la musique…")).size(11.5).color(TEXT_FAINT));
                            for (label, m) in [(tr("Dans 15 min"), Some(15)), (tr("Dans 30 min"), Some(30)), (tr("Dans 1 h"), Some(60)), (tr("À la fin du titre"), Some(0))] {
                                if ui.button(label).clicked() {
                                    let _ = self.tx.send(Cmd::Sleep(m));
                                }
                            }
                            if st.sleep.is_some() {
                                ui.separator();
                                if ui.button(tr("Désactiver le minuteur")).clicked() {
                                    let _ = self.tx.send(Cmd::Sleep(None));
                                }
                            }
                        });
                        if let Some(txt) = sleep_txt.as_deref().filter(|_| sleep_shown) {
                            ui.label(RichText::new(txt).size(10.5).color(k::accent()));
                        }
                        if end_menu {
                            ui.add_space(6.0);
                        } else {
                            k::vsep(ui);
                        }
                        let modes = [
                            (EndMode::Radio, tr("Fin : radio"), Icon::Radio),
                            (EndMode::Loop, tr("Fin : boucle"), Icon::Repeat),
                            (EndMode::Stop, tr("Fin : arrêt"), Icon::Stop),
                            (EndMode::One, tr("Répéter le titre"), Icon::RepeatOne),
                        ];
                        let sel = modes.iter().position(|m| m.0 == self.cfg.end_mode).unwrap_or(0);
                        let mut picked = None;
                        if end_menu {
                            let b = k::icon_button(ui, modes[sel].2, 28.0, TEXT_2).on_hover_text(modes[sel].1);
                            egui::Popup::menu(&b).show(|ui| {
                                ui.set_min_width(150.0);
                                for (i, m) in modes.iter().enumerate() {
                                    if ui.selectable_label(i == sel, m.1).clicked() {
                                        picked = Some(i);
                                    }
                                }
                            });
                        } else {
                            picked = k::segmented(ui, &modes.map(|m| (m.1, Some(m.2))), sel);
                        }
                        if let Some(i) = picked {
                            self.cfg.end_mode = modes[i].0;
                            let _ = self.tx.send(Cmd::SetEndMode(modes[i].0));
                            self.cfg.save();
                        }
                        if end_label {
                            ui.label(RichText::new(modes[picked.unwrap_or(sel)].1).size(11.0).color(TEXT_FAINT));
                        }
                    });
                });
            });
        if let Some(a) = artist_req {
            let ctx = ui.ctx().clone();
            self.open_from_list(|s| s.open_artist(&ctx, &a));
        }
    }

    // ------------------------------------------------------------------ Réglages

    fn offline_settings(&mut self, ui: &mut egui::Ui, lists: Vec<(String, String, usize, usize, u64)>, jump: bool) {
        if lists.is_empty() {
            return;
        }
        if jump {
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        k::section_label(ui, tr("Hors ligne"));
        ui.add_space(6.0);
        let mut delete = None;
        k::card(ui, |ui| {
            ui.set_width(ui.available_width());
            for (key, name, have, total, bytes) in &lists {
                let desc = trf("{} titres sur {} · {} Mo", &[&have.to_string(), &total.to_string(), &(bytes / 1_048_576).to_string()]);
                k::setting_row(ui, &crate::offline::label(key, name), &desc, |ui| {
                    let sure = self.offline_delete.as_deref() == Some(key.as_str());
                    if k::button(ui, if sure { tr("Confirmer ?") } else { tr("Supprimer") }, None, false).clicked() {
                        if sure {
                            delete = Some(key.clone());
                        } else {
                            self.offline_delete = Some(key.clone());
                        }
                    }
                });
            }
        });
        if let Some(key) = delete {
            self.yt.offline.delete(&key);
            self.offline_delete = None;
            forget_offline_status();
        }
        ui.add_space(20.0);
    }

    fn settings_view(&mut self, ui: &mut egui::Ui) {
        let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
        // Mode démo seulement : position imposée pour les captures (YTM_SCROLL=0), egui restaurant la dernière
        if let Some(y) = self.demo.as_ref().and_then(|_| std::env::var("YTM_SCROLL").ok()).and_then(|v| v.parse().ok()) {
            area = area.vertical_scroll_offset(y);
        }
        area.show(ui, |ui| {
            centered_column(ui, 760.0, 36.0, |ui| {
                ui.label(RichText::new(tr("Réglages")).font(k::bold(24.0)).color(TEXT));
                ui.add_space(12.0);
                // Sommaire : une pastille par section, qui y fait défiler la page
                let offline = self.yt.offline.summary();
                let mut jump: Option<&str> = None;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                    for name in ["Lecture", "Hors ligne", "Compte YouTube", "Démarrage et fenêtre", "Intégrations", "À propos"] {
                        if (name != "Hors ligne" || !offline.is_empty()) && k::chip(ui, tr(name)).clicked() {
                            jump = Some(name);
                        }
                    }
                });
                ui.add_space(18.0);
                let section = |ui: &mut egui::Ui, name: &'static str| {
                    if jump == Some(name) {
                        ui.scroll_to_cursor(Some(egui::Align::TOP));
                    }
                    k::section_label(ui, tr(name));
                };
                let mut changed = false;

                section(ui, "Lecture");
                ui.add_space(6.0);
                k::card(ui, |ui| {
                    ui.set_width(ui.available_width());
                    k::setting_row(ui, tr("Fondu enchaîné"), tr("Durée du chevauchement entre deux titres."), |ui| {
                        let txt = if self.cfg.crossfade_secs == 0.0 { tr("désactivé").to_string() } else { format!("{:.1} s", self.cfg.crossfade_secs) };
                        ui.add_sized([62.0, 18.0], egui::Label::new(RichText::new(txt).color(TEXT_WEAK)));
                        let (resp, new) = k::slider_bar(ui, self.cfg.crossfade_secs / 12.0, 150.0, k::accent());
                        if resp.dragged() || resp.clicked() {
                            self.cfg.crossfade_secs = (new * 24.0).round() / 2.0;
                            let _ = self.tx.send(Cmd::SetCrossfade(self.cfg.crossfade_secs));
                        }
                        // Écrit sur le disque au relâchement, pas à chaque cran
                        changed |= resp.drag_stopped() || resp.clicked();
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("À la fin de la file"), tr("Radio : titres du même style choisis par YouTube."), |ui| {
                        let sel = match self.cfg.end_mode {
                            EndMode::Radio => 0,
                            EndMode::Loop => 1,
                            EndMode::Stop => 2,
                            EndMode::One => 3,
                        };
                        if let Some(i) = k::segmented(ui, &[(tr("Radio"), None), (tr("Boucle"), None), (tr("Arrêt"), None), (tr("Titre"), None)], sel) {
                            let m = [EndMode::Radio, EndMode::Loop, EndMode::Stop, EndMode::One][i];
                            self.cfg.end_mode = m;
                            let _ = self.tx.send(Cmd::SetEndMode(m));
                            changed = true;
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    let mut mix_changed = false;
                    k::setting_row(ui, tr("Automix"), tr("Cale le tempo et les temps du titre suivant sur le titre en cours, comme un DJ (tempos à moins de 6 % d'écart)."), |ui| {
                        mix_changed |= k::toggle(ui, &mut self.cfg.automix_sync).changed();
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Style de transition"), tr("Fondu : classique. Mélange : les basses s'échangent au milieu. Montée : le titre suivant s'ouvre peu à peu."), |ui| {
                        if let Some(i) = k::segmented(ui, &[(tr("Fondu"), None), (tr("Mélange"), None), (tr("Montée"), None)], self.cfg.transition as usize) {
                            self.cfg.transition = i as u8;
                            mix_changed = true;
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Aléatoire intelligent"), tr("En aléatoire, enchaîne de préférence des titres au tempo proche parmi ceux déjà prêts."), |ui| {
                        mix_changed |= k::toggle(ui, &mut self.cfg.smart_shuffle).changed();
                    });
                    if mix_changed {
                        let _ = self.tx.send(Cmd::SetAutomix(self.cfg.automix()));
                        changed = true;
                    }
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Fondu intelligent"), tr("Coupe les silences de début et de fin pour enchaîner sans trou."), |ui| {
                        if k::toggle(ui, &mut self.cfg.trim_silence).changed() {
                            let _ = self.tx.send(Cmd::SetTrim(self.cfg.trim_silence));
                            changed = true;
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Volume égalisé"), tr("Même niveau sonore d'un titre à l'autre."), |ui| {
                        if k::toggle(ui, &mut self.cfg.normalize).changed() {
                            let _ = self.tx.send(Cmd::SetNormalize(self.cfg.normalize));
                            changed = true;
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Volume progressif"), tr("Plus de finesse à bas volume."), |ui| {
                        if k::toggle(ui, &mut self.cfg.ratio_volume).changed() {
                            let _ = self.tx.send(Cmd::SetRatio(self.cfg.ratio_volume));
                            changed = true;
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Lecture immédiate"), tr("Lance un titre pendant son téléchargement, sans attendre qu'il soit complet."), |ui| {
                        if k::toggle(ui, &mut self.cfg.stream_play).changed() {
                            let _ = self.tx.send(Cmd::SetStream(self.cfg.stream_play));
                            changed = true;
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Précharger 3 titres d'avance"), tr("Skip instantané. Désactivé : seul le titre suivant est préparé, juste avant la fin."), |ui| {
                        if k::toggle(ui, &mut self.cfg.preload_ahead).changed() {
                            let _ = self.tx.send(Cmd::SetPreload(self.cfg.preload_ahead));
                            changed = true;
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Cache audio"), tr("Garde les titres écoutés sur ton disque : ils se relancent sans attente, même après un redémarrage. Les plus anciens partent en premier."), |ui| {
                        let sizes = [0u32, 200, 500, 1000];
                        let cur = sizes.iter().position(|&s| s == self.cfg.cache_mb).unwrap_or(0);
                        if let Some(i) = k::segmented(ui, &[(tr("Non"), None), (tr("200 Mo"), None), (tr("500 Mo"), None), (tr("1 Go"), None)], cur) {
                            self.cfg.cache_mb = sizes[i];
                            let _ = self.tx.send(Cmd::SetCacheSize(self.cfg.cache_mb));
                            changed = true;
                        }
                        // Deux clics, comme la suppression d'un téléchargement
                        let sure = self.offline_delete.as_deref() == Some(CONFIRM_CACHE);
                        if self.cfg.cache_mb > 0 && k::button(ui, if sure { tr("Confirmer ?") } else { tr("Vider") }, None, false).clicked() {
                            if sure {
                                let _ = self.tx.send(Cmd::ClearCache);
                                self.error = tr("Cache audio vidé.").into();
                                self.offline_delete = None;
                            } else {
                                self.offline_delete = Some(CONFIRM_CACHE.into());
                            }
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Reprendre au lancement"), tr("Retrouver la file et la position, en pause."), |ui| {
                        changed |= k::toggle(ui, &mut self.cfg.resume_on_start).changed();
                    });
                });

                ui.add_space(22.0);
                self.offline_settings(ui, offline, jump == Some("Hors ligne"));

                section(ui, "Compte YouTube");
                ui.add_space(6.0);
                k::card(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let connected = self.connected();
                    let desc = if connected { tr("Bibliothèque, likes, playlists et audio Premium actifs.") } else { tr("Sans compte : recherche et écoute uniquement.") };
                    k::setting_row(ui, if connected { tr("Connecté") } else { tr("Non connecté") }, desc, |ui| {
                        let label = if self.login_running { tr("Connexion…") } else if connected { tr("Reconnecter") } else { tr("Se connecter avec Google") };
                        // De droite à gauche : « Reconnecter » au bord, « Se déconnecter » à côté
                        if k::button_if(ui, !self.login_running, label, None, !connected).clicked() {
                            self.start_login();
                        }
                        if connected && !self.login_running && k::button(ui, tr("Se déconnecter"), None, false).clicked() {
                            self.logout();
                            UI.with(|u| u.borrow_mut().cookies = None);
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Extension Chrome / Edge"), tr("Alternative si Google refuse la fenêtre de connexion."), |ui| {
                        if k::button(ui, tr("Ouvrir le dossier"), None, false).clicked() {
                            screens::open(&connect::extension_dir().display().to_string());
                        }
                    });
                });

                ui.add_space(22.0);
                section(ui, "Démarrage et fenêtre");
                ui.add_space(6.0);
                k::card(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let mut auto = false;
                    k::setting_row(ui, tr("Lancer avec Windows"), "", |ui| {
                        auto |= k::toggle(ui, &mut self.cfg.autostart).changed();
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Démarrer caché"), tr("Au lancement avec Windows, rester dans la zone de notification."), |ui| {
                        auto |= k::toggle(ui, &mut self.cfg.start_minimized).changed();
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("La croix"), tr("Quitter arrête tout. Zone de notification : la musique continue, l'icône reste près de l'horloge."), |ui| {
                        if let Some(i) = k::segmented(ui, &[(tr("Quitter"), None), (tr("Zone de notification"), None)], self.cfg.close_to_tray_v2 as usize) {
                            self.cfg.close_to_tray_v2 = i == 1;
                            changed = true;
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Le bouton réduire"), tr("Barre des tâches : comme une appli normale. Zone de notification : disparaît de la barre des tâches."), |ui| {
                        if let Some(i) = k::segmented(ui, &[(tr("Barre des tâches"), None), (tr("Zone de notification"), None)], self.cfg.minimize_to_tray as usize) {
                            self.cfg.minimize_to_tray = i == 1;
                            changed = true;
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Notification de titre"), tr("Affiche le titre suivant dans une notification Windows quand l'appli est en arrière-plan."), |ui| {
                        if k::toggle(ui, &mut self.cfg.notify).changed() {
                            let _ = self.tx.send(Cmd::SetNotify(self.cfg.notify));
                            changed = true;
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Couleurs"), tr("Pochette : aux couleurs du titre en cours. Aurore : celles de l'icône."), |ui| {
                        let sel = match self.cfg.color_mode {
                            ColorMode::Pochette => 0,
                            ColorMode::Aurore => 1,
                            ColorMode::Sobre => 2,
                        };
                        if let Some(i) = k::segmented(ui, &[(tr("Pochette"), None), (tr("Aurore"), None), (tr("Sobre"), None)], sel) {
                            self.cfg.color_mode = [ColorMode::Pochette, ColorMode::Aurore, ColorMode::Sobre][i];
                            changed = true;
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Langue"), tr("Langue de l'interface."), |ui| {
                        if let Some(i) = k::segmented(ui, &[(tr("Auto"), None), ("Français", None), ("English", None)], self.cfg.language as usize) {
                            self.cfg.language = i as u8;
                            crate::i18n::apply(self.cfg.language);
                            changed = true;
                        }
                    });
                    if auto {
                        changed = true;
                        let r = if self.demo.is_none() { crate::win::set_autostart(self.cfg.autostart, self.cfg.start_minimized) } else { Ok(()) };
                        if let Err(e) = r {
                            self.error = trf("Démarrage auto impossible : {}", &[&e.to_string()]);
                        }
                    }
                });

                ui.add_space(22.0);
                section(ui, "Intégrations");
                ui.add_space(6.0);
                k::card(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let mut discord_changed = false;
                    k::setting_row(ui, tr("Discord"), tr("Affiche « Écoute YouTube Music » avec le titre, l'artiste et la pochette."), |ui| {
                        discord_changed |= k::toggle(ui, &mut self.cfg.discord_enabled).changed();
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("ID d'application personnalisé"), tr("Facultatif : laisse vide pour utiliser celui de EncoreTube."), |ui| {
                        let r = ui.add(egui::TextEdit::singleline(&mut self.cfg.discord_client_id).hint_text(tr("Par défaut")).desired_width(170.0));
                        discord_changed |= r.lost_focus();
                    });
                    if discord_changed {
                        changed = true;
                        let _ = self.tx.send(Cmd::SetDiscord(self.cfg.discord_id()));
                    }
                });

                ui.add_space(22.0);
                section(ui, "À propos");
                ui.add_space(6.0);
                k::card(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let ytv = if self.ytdlp_version.is_empty() { "…".to_string() } else { self.ytdlp_version.clone() };
                    k::setting_row(ui, &format!("EncoreTube {VERSION}"), &trf("yt-dlp {} · mis à jour automatiquement chaque jour", &[&ytv]), |ui| {
                        if k::button(ui, tr("Mettre à jour yt-dlp"), Some(Icon::Download), false).clicked() {
                            self.error = tr("Mise à jour de yt-dlp lancée…").into();
                            self.update_ytdlp();
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Mises à jour"), tr("EncoreTube vérifie chaque jour s'il existe une nouvelle version."), |ui| {
                        if self.update.is_some() {
                            if k::button_if(ui, !self.updating, if self.updating { tr("Installation…") } else { tr("Mettre à jour") }, Some(Icon::Download), true).clicked() {
                                self.install_update();
                            }
                        } else if k::button(ui, tr("Rechercher"), None, false).clicked() {
                            self.check_update(true);
                        }
                    });
                    k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                    k::setting_row(ui, tr("Dossier de l'appli"), tr("Réglages, journal, outils."), |ui| {
                        if k::button(ui, tr("Ouvrir"), None, false).clicked() {
                            screens::open(&config::base_dir().display().to_string());
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(RichText::new(tr("Client non officiel, sans lien avec YouTube ni Google. Licence MIT. Police Inter (SIL OFL).")).size(11.5).color(TEXT_FAINT));
                    if !REPO_URL.is_empty() {
                        ui.hyperlink_to(tr("Code source"), REPO_URL);
                    }
                    ui.add_space(8.0);
                });
                if changed {
                    self.cfg.save();
                }
            });
        });
    }

    // ------------------------------------------------------------------ Notifications

    fn draw_toasts(&mut self, ctx: &egui::Context) {
        self.toasts.retain(|t| t.at.elapsed() < Duration::from_secs(5));
        if self.toasts.is_empty() {
            return;
        }
        let screen = ctx.content_rect();
        let mut y = screen.bottom() - PLAYER_H - 14.0;
        let mut dismiss = None;
        for (i, t) in self.toasts.iter().enumerate().rev() {
            let width = 340.0;
            let age = t.at.elapsed().as_secs_f32();
            let alpha = (age / 0.15).min(1.0) * ((5.0 - age) / 0.3).clamp(0.0, 1.0);
            let galley = ctx.fonts_mut(|f| f.layout(t.text.clone(), k::regular(12.5), TEXT, width - 52.0));
            let h = galley.size().y + 22.0;
            let rect = Rect::from_min_size(egui::pos2(screen.right() - width - 16.0, y - h), egui::vec2(width, h));
            y -= h + 8.0;
            egui::Area::new(egui::Id::unique(("toast", i)))
                .order(egui::Order::Tooltip)
                .fixed_pos(rect.min)
                .show(ctx, |ui| {
                    ui.set_opacity(alpha);
                    let resp = ui.allocate_rect(Rect::from_min_size(rect.min, rect.size()), Sense::click());
                    let p = ui.painter();
                    p.add(egui::Shape::Rect(egui::epaint::RectShape::filled(rect.translate(egui::vec2(0.0, 6.0)), 10.0, Color32::from_black_alpha(90))));
                    p.rect(rect, 10.0, SURFACE_2, Stroke::new(1.0, k::BORDER_STRONG), egui::StrokeKind::Inside);
                    let col = match t.kind {
                        ToastKind::Success => k::SUCCESS,
                        ToastKind::Warn => k::WARNING,
                        ToastKind::Info => k::accent(),
                    };
                    p.circle_filled(egui::pos2(rect.left() + 18.0, rect.top() + 11.0 + 8.0), 4.0, col);
                    p.galley(egui::pos2(rect.left() + 32.0, rect.top() + 11.0), galley, TEXT);
                    if resp.clicked() {
                        dismiss = Some(i);
                    }
                });
        }
        if let Some(i) = dismiss {
            self.toasts.remove(i);
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    // ------------------------------------------------------------------ Palette de commandes

    /// Nouvelle recherche (onglet Titres)
    pub fn start_search(&mut self, ctx: &egui::Context, q: String) {
        self.view = View::List;
        self.selected_nav = format!("« {q} »");
        self.results_title = self.selected_nav.clone();
        self.search = Some(SearchState { query: q, tab: 0, cache: Default::default() });
        self.source = None;
        self.back = None;
        self.show_search_tab(ctx, 0);
    }

    /// Affiche un onglet : depuis le cache, sinon une seule requête
    pub(crate) fn show_search_tab(&mut self, ctx: &egui::Context, tab: usize) {
        let Some(s) = &mut self.search else { return };
        s.tab = tab;
        self.filter.clear();
        self.load_error = false;
        self.req += 1;
        if let Some(items) = s.cache.get(&tab) {
            self.results = items.clone();
            self.busy = false;
            return;
        }
        let (q, section, req) = (s.query.clone(), SEARCH_TABS[tab].1, self.req);
        self.results.clear();
        self.busy = true;
        let (yt, api, tx, c) = (self.yt.clone(), self.api.clone(), self.job_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            // Titres / vidéos : yt-dlp ; albums, artistes, playlists : API YouTube Music (noms et pochettes)
            let r = if tab <= 1 { yt.search(&q, section) } else { api.search(&q, section) };
            let _ = tx.send(crate::Job::Search(req, q, tab, r));
            c.request_repaint();
        });
    }

    pub fn open_palette(&mut self) {
        self.palette = Some(Palette::default());
    }

    fn palette_items(&self, q: &str, st: &Shared) -> Vec<PalItem> {
        let ql = q.trim().to_lowercase();
        let matches = |s: &str| ql.is_empty() || s.to_lowercase().contains(&ql);
        let mut items = Vec::new();
        if !ql.is_empty() {
            items.push(PalItem {
                section: tr("Recherche"),
                icon: Icon::Search,
                title: trf("Rechercher « {} »", &[q.trim()]),
                hint: "YouTube Music".into(),
                hl: None,
                action: PalAction::Search(q.trim().to_string()),
            });
        }
        let paused = st.paused || st.index.is_none();
        let actions: Vec<(Icon, &str, &str, PalAction)> = vec![
            (if paused { Icon::Play } else { Icon::Pause }, if paused { tr("Lecture") } else { tr("Pause") }, tr("Espace"), PalAction::TogglePause),
            (Icon::Next, tr("Titre suivant"), "Ctrl →", PalAction::Next),
            (Icon::Prev, tr("Titre précédent"), "Ctrl ←", PalAction::Prev),
            (Icon::Heart, tr("Titres likés"), "", PalAction::Liked),
            (Icon::Clock, tr("Historique"), "", PalAction::History),
            (Icon::Home, tr("Accueil"), "", PalAction::Home),
            (Icon::Queue, if self.cfg.show_queue { tr("Masquer la file d'attente") } else { tr("Afficher la file d'attente") }, "", PalAction::ToggleQueue),
            (Icon::Download, tr("Importer mes playlists"), "", PalAction::Import),
            (Icon::User, if self.connected() { tr("Reconnecter le compte") } else { tr("Se connecter avec Google") }, "", PalAction::Login),
            (Icon::Gear, tr("Réglages"), "", PalAction::Settings),
            (Icon::Download, tr("Mettre à jour yt-dlp"), "", PalAction::UpdateYtdlp),
        ];
        for (icon, title, hint, action) in actions {
            if matches(title) {
                items.push(PalItem { section: tr("Actions"), icon, title: title.into(), hint: hint.into(), hl: k::find_ci(title, q.trim()), action });
            }
        }
        for p in &self.cfg.playlists {
            if matches(&p.name) {
                // À droite : le nombre de titres quand la playlist a déjà été chargée, sinon rien
                let hint = p.count.map(|n| tracks_label(n as usize)).unwrap_or_default();
                items.push(PalItem { section: tr("Playlists"), icon: Icon::List, title: p.name.clone(), hint, hl: k::find_ci(&p.name, q.trim()), action: PalAction::Playlist(p.clone()) });
            }
        }
        if !ql.is_empty() {
            // 8 premiers titres trouvés dans la liste affichée ; la liste n'est clonée qu'à l'exécution
            let found = self.results.iter().enumerate().filter_map(|(i, it)| if let Item::Track(t) = it { Some((i, t)) } else { None });
            for (i, t) in found.filter(|(_, t)| matches(&t.title) || matches(&t.artist)).take(8) {
                items.push(PalItem { section: tr("Titres"), icon: Icon::Play, title: t.title.clone(), hint: t.artist.clone(), hl: k::find_ci(&t.title, q.trim()), action: PalAction::PlayTrack(i) });
            }
        }
        items
    }

    fn run_palette(&mut self, ctx: &egui::Context, a: PalAction) {
        match a {
            PalAction::Search(q) => self.start_search(ctx, q),
            PalAction::TogglePause => {
                let _ = self.tx.send(Cmd::TogglePause);
            }
            PalAction::Next => {
                let _ = self.tx.send(Cmd::Next);
            }
            PalAction::Prev => {
                let _ = self.tx.send(Cmd::Prev);
            }
            PalAction::Liked => self.open_liked(ctx),
            PalAction::History => self.open_history(ctx),
            PalAction::Home => self.view = View::Home,
            PalAction::Settings => self.view = View::Settings,
            PalAction::Import => self.import_playlists(ctx),
            PalAction::Login => self.start_login(),
            PalAction::ToggleQueue => {
                self.cfg.show_queue = !self.cfg.show_queue;
                self.cfg.save();
            }
            PalAction::UpdateYtdlp => {
                self.error = tr("Mise à jour de yt-dlp lancée…").into();
                self.update_ytdlp();
            }
            PalAction::Playlist(p) => self.open_playlist(ctx, &p.name, &p.url),
            PalAction::PlayTrack(ri) => self.play_result(ri),
        }
    }

    fn palette_window(&mut self, ctx: &egui::Context, st: &Shared) {
        let Some(mut pal) = self.palette.take() else { return };
        let screen = ctx.content_rect();
        let width = 620.0_f32.min(screen.width() - 40.0);
        let (esc, up, down, enter) = ctx.input(|i| {
            (i.key_pressed(egui::Key::Escape), i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown), i.key_pressed(egui::Key::Enter))
        });
        let items = self.palette_items(&pal.query, st);
        if down && !items.is_empty() {
            pal.sel = (pal.sel + 1).min(items.len() - 1);
        }
        if up {
            pal.sel = pal.sel.saturating_sub(1);
        }
        pal.sel = pal.sel.min(items.len().saturating_sub(1));

        let mut run: Option<usize> = if enter && !items.is_empty() { Some(pal.sel) } else { None };
        let mut close = esc;

        // Voile
        egui::Area::new(egui::Id::unique("palette-veil")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let r = ui.allocate_rect(screen, Sense::click());
            ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(140));
            if r.clicked() {
                close = true;
            }
        });
        let top = screen.top() + (screen.height() * 0.14).max(40.0);
        egui::Area::new(egui::Id::unique("palette"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(screen.center().x - width / 2.0, top))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(SURFACE_2)
                    .stroke(Stroke::new(1.0, k::BORDER_STRONG))
                    .corner_radius(CornerRadius::same(12))
                    .shadow(egui::Shadow { offset: [0, 24], blur: 60, spread: 0, color: Color32::from_black_alpha(160) })
                    .show(ui, |ui| {
                        ui.set_width(width);
                        // Champ de saisie
                        egui::Frame::new().inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                k::paint_icon(ui, Icon::Search, 16.0, TEXT_WEAK);
                                let r = ui.add(
                                    egui::TextEdit::singleline(&mut pal.query)
                                        .id(egui::Id::unique("palette-input"))
                                        .hint_text(tr("Rechercher un titre, une playlist ou une action…"))
                                        .frame(egui::Frame::NONE)
                                        .font(k::regular(15.0))
                                        .desired_width(f32::INFINITY),
                                );
                                if !pal.opened {
                                    r.request_focus();
                                    pal.opened = true;
                                }
                                if r.changed() {
                                    pal.sel = 0;
                                }
                            });
                        });
                        let full = ui.min_rect();
                        k::hline(ui, ui.cursor().top(), full.left(), full.right());

                        // Résultats
                        egui::Frame::new().inner_margin(Margin::symmetric(8, 8)).show(ui, |ui| {
                            egui::ScrollArea::vertical().max_height(380.0).auto_shrink([false, true]).show(ui, |ui| {
                                if items.is_empty() {
                                    ui.add_space(14.0);
                                    ui.vertical_centered(|ui| ui.label(RichText::new(tr("Aucun résultat")).color(TEXT_FAINT)));
                                    ui.add_space(14.0);
                                }
                                let mut last_section = "";
                                for (i, it) in items.iter().enumerate() {
                                    if it.section != last_section {
                                        last_section = it.section;
                                        ui.add_space(if i == 0 { 2.0 } else { 8.0 });
                                        ui.horizontal(|ui| {
                                            ui.add_space(8.0);
                                            ui.label(RichText::new(it.section).size(11.0).color(TEXT_FAINT));
                                        });
                                    }
                                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 36.0), Sense::click());
                                    if resp.hovered() && ui.input(|i| i.pointer.delta().length_sq() > 0.0) {
                                        pal.sel = i;
                                    }
                                    let sel = i == pal.sel;
                                    if sel {
                                        ui.painter().rect_filled(rect, 8.0, k::selected_fill());
                                        if up || down {
                                            ui.scroll_to_rect(rect, None);
                                        }
                                    }
                                    let p = ui.painter();
                                    k::paint_icon_at(p, Rect::from_center_size(egui::pos2(rect.left() + 20.0, rect.center().y), egui::vec2(13.0, 13.0)), it.icon, if sel { TEXT } else { TEXT_WEAK });
                                    let g = k::truncated_hl(ui, &it.title, it.hl, 13.5, TEXT, rect.width() - 220.0);
                                    p.galley(egui::pos2(rect.left() + 40.0, rect.center().y - g.size().y / 2.0), g, TEXT);
                                    if !it.hint.is_empty() {
                                        let gh = k::truncated(ui, &it.hint, k::regular(12.0), TEXT_FAINT, 160.0);
                                        p.galley(egui::pos2(rect.right() - 12.0 - gh.size().x, rect.center().y - gh.size().y / 2.0), gh, TEXT_FAINT);
                                    }
                                    if resp.clicked() {
                                        run = Some(i);
                                    }
                                }
                            });
                        });

                        // Pied de palette
                        let full = ui.min_rect();
                        k::hline(ui, ui.cursor().top(), full.left(), full.right());
                        egui::Frame::new().fill(SURFACE).corner_radius(CornerRadius { nw: 0, ne: 0, sw: 12, se: 12 }).inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
                            ui.set_width(width - 28.0);
                            ui.horizontal(|ui| {
                                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(16.0, 16.0)).corner_radius(3.0));
                                ui.label(RichText::new("EncoreTube").size(12.0).color(TEXT_WEAK));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    k::kbd(ui, tr("Échap"));
                                    ui.label(RichText::new(tr("Fermer")).size(12.0).color(TEXT_FAINT));
                                    ui.add_space(8.0);
                                    k::kbd(ui, "↵");
                                    ui.label(RichText::new(tr("Ouvrir")).size(12.0).color(TEXT_FAINT));
                                });
                            });
                        });
                    });
            });

        if let Some(i) = run {
            if let Some(it) = items.into_iter().nth(i) {
                self.run_palette(ctx, it.action);
            }
            close = true;
        }
        if !close {
            self.palette = Some(pal);
        }
    }

    // ------------------------------------------------------------------ Écran d'accueil

    pub fn welcome_window(&mut self, ctx: &egui::Context) {
        let status = self.tools_status.lock().unwrap().clone();
        let tools_failed = self.tools_failed;
        let mut close = false;
        egui::Modal::new(egui::Id::unique("welcome"))
            .backdrop_color(Color32::from_black_alpha(170))
            .frame(
                egui::Frame::new()
                    .fill(SURFACE_2)
                    .stroke(Stroke::new(1.0, k::BORDER_STRONG))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin::same(28))
                    .shadow(egui::Shadow { offset: [0, 24], blur: 60, spread: 0, color: Color32::from_black_alpha(160) }),
            )
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(44.0, 44.0)).corner_radius(10.0));
                ui.add_space(14.0);
                ui.label(RichText::new(tr("Bienvenue dans EncoreTube")).font(k::bold(22.0)).color(TEXT));
                ui.add_space(2.0);
                ui.label(RichText::new(tr("Un lecteur YouTube Music léger, avec fondu enchaîné.")).color(TEXT_WEAK));
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if status.is_empty() {
                        ui.painter().circle_filled(ui.cursor().min + egui::vec2(4.0, 9.0), 3.5, k::SUCCESS);
                        ui.add_space(14.0);
                        ui.label(RichText::new(tr("Lecteur prêt")).size(12.5).color(TEXT_WEAK));
                    } else if tools_failed {
                        ui.label(RichText::new(&status).size(12.5).color(k::WARNING));
                    } else {
                        ui.spinner();
                        ui.label(RichText::new(&status).size(12.5).color(TEXT_WEAK));
                    }
                });
                ui.add_space(18.0);
                k::hline(ui, ui.cursor().top(), ui.min_rect().left(), ui.min_rect().right());
                ui.add_space(18.0);
                ui.label(RichText::new(tr("Connecte ton compte")).font(k::bold(14.0)).color(TEXT));
                let hint = if self.login_running {
                    tr("La fenêtre de connexion Google est ouverte : connecte-toi, elle se fermera toute seule.")
                } else {
                    tr("Pour retrouver ta bibliothèque, tes likes et l'audio Premium. Une fenêtre Google s'ouvre, puis se ferme toute seule.")
                };
                ui.label(RichText::new(hint).size(12.5).color(TEXT_WEAK));
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    let label = if self.login_running { tr("Connexion en cours…") } else { tr("Se connecter avec Google") };
                    if k::button_if(ui, !self.login_running, label, Some(Icon::User), true).clicked() {
                        self.start_login();
                    }
                    if self.login_running {
                        ui.spinner();
                    }
                    if k::button(ui, tr("Plus tard"), None, false).clicked() {
                        self.cancel_login();
                        close = true;
                    }
                });
                ui.add_space(16.0);

                let toggle = if self.show_ext { tr("Masquer les autres méthodes") } else { tr("Autres méthodes de connexion") };
                if ui.add(egui::Label::new(RichText::new(toggle).size(12.5).color(k::accent())).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.show_ext = !self.show_ext;
                }
                if self.show_ext {
                    ui.add_space(10.0);
                    ui.label(RichText::new(tr("Extension Chrome / Edge")).font(k::bold(13.0)).color(TEXT));
                    for (n, text) in [
                        ("1", tr("Ouvre chrome://extensions (ou edge://extensions) et active le Mode développeur.")),
                        ("2", tr("« Charger l'extension non empaquetée » → choisis le dossier extension-chrome.")),
                        ("3", tr("Connecte-toi sur music.youtube.com dans ce navigateur : c'est tout.")),
                    ] {
                        step(ui, n, text);
                    }
                    ui.add_space(6.0);
                    if k::button(ui, tr("Ouvrir le dossier de l'extension"), None, false).clicked() {
                        screens::open(&connect::extension_dir().display().to_string());
                    }
                    ui.add_space(14.0);
                    ui.label(RichText::new(tr("Fichier cookies.txt")).font(k::bold(13.0)).color(TEXT));
                    for (n, text) in [
                        ("1", tr("En navigation privée, connecte-toi sur music.youtube.com.")),
                        ("2", tr("Exporte les cookies avec « Get cookies.txt LOCALLY » sous le nom cookies.txt dans le dossier de l'appli.")),
                        ("3", tr("Ferme la fenêtre privée sans te déconnecter, puis clique sur Vérifier.")),
                    ] {
                        step(ui, n, text);
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if k::button(ui, tr("Dossier de l'appli"), None, false).clicked() {
                            screens::open(&config::base_dir().display().to_string());
                        }
                        if k::button(ui, tr("Vérifier"), Some(Icon::Check), false).clicked() {
                            if self.yt.has_cookies() {
                                self.on_account_connected();
                            } else {
                                self.error = tr("cookies.txt introuvable dans le dossier de l'appli.").into();
                            }
                        }
                    });
                }
                ui.add_space(14.0);
                ui.label(RichText::new(tr("Sans compte, la recherche et l'écoute fonctionnent quand même.")).size(11.5).color(TEXT_FAINT));
            });
        if close {
            self.show_welcome = false;
        }
    }

    /// Raccourcis clavier (hors saisie de texte)
    pub fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::Key;
        // Fenêtre modale ouverte (bienvenue, nouvelle playlist) : elle seule reçoit le clavier (Échap et Entrée y sont gérés)
        if ctx.memory(|m| m.top_modal_layer().is_some()) {
            return;
        }
        let (palette, find, space, next, prev, up, down) = ctx.input(|i| {
            let c = i.modifiers.command;
            (
                c && i.key_pressed(Key::K),
                c && i.key_pressed(Key::F),
                i.key_pressed(Key::Space),
                c && i.key_pressed(Key::ArrowRight),
                c && i.key_pressed(Key::ArrowLeft),
                c && i.key_pressed(Key::ArrowUp),
                c && i.key_pressed(Key::ArrowDown),
            )
        });
        let (fwd, back, like_key, mini_key) = ctx.input(|i| {
            let plain = !i.modifiers.command && !i.modifiers.alt;
            (
                plain && i.key_pressed(Key::ArrowRight),
                plain && i.key_pressed(Key::ArrowLeft),
                plain && i.key_pressed(Key::L),
                plain && i.key_pressed(Key::M),
            )
        });
        if find && self.palette.is_none() && self.filter_visible() {
            ctx.memory_mut(|m| m.request_focus(egui::Id::unique("list-filter")));
            ctx.request_repaint();
            return;
        }
        if palette || find {
            if self.palette.is_some() {
                self.palette = None;
            } else {
                self.open_palette();
            }
            return;
        }
        if self.palette.is_some() {
            return;
        }
        // Retour arrière : bouton « précédent » de la souris ou Alt+←
        let typing = ctx.egui_wants_keyboard_input();
        if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1) || (!typing && i.modifiers.alt && !i.modifiers.command && i.key_pressed(Key::ArrowLeft))) {
            self.go_back(ctx);
        }
        if typing {
            return;
        }
        if space {
            let _ = self.tx.send(Cmd::TogglePause);
        }
        if next {
            let _ = self.tx.send(Cmd::Next);
        }
        if prev {
            let _ = self.tx.send(Cmd::Prev);
        }
        // ← / → : reculer ou avancer de 5 s
        if fwd || back {
            let st = self.shared.lock().unwrap().clone();
            if st.dur > 0.0 {
                let to = (st.pos + if fwd { 5.0 } else { -5.0 }).clamp(0.0, (st.dur - 1.0).max(0.0));
                let _ = self.tx.send(Cmd::Seek(to));
            }
        }
        // L : j'aime le titre en cours
        if like_key {
            let st = self.shared.lock().unwrap().clone();
            if let Some(t) = st.index.and_then(|i| st.queue.get(i)).cloned() {
                self.toggle_like(&t);
            }
        }
        // M : mini-lecteur
        if mini_key {
            self.mini = !self.mini;
        }
        if up || down {
            self.cfg.volume = (self.cfg.volume + if up { 0.05 } else { -0.05 }).clamp(0.0, 1.0);
            let _ = self.tx.send(Cmd::SetVolume(self.cfg.volume));
            self.cfg.save();
        }
    }
}

/// Panneau de droite : réduit au minimum dans une petite fenêtre, sans toucher à la largeur choisie en grand
fn side_panel(ui: &egui::Ui, id: &str, default: f32, min: f32, max: f32) -> egui::Panel {
    let avail = ui.available_width();
    if avail < 660.0 {
        egui::Panel::right(format!("{id}-etroit")).resizable(false).exact_size(240.0)
    } else {
        egui::Panel::right(id.to_string()).resizable(true).default_size(default).size_range(min..=max.min(avail - 340.0))
    }
}

fn step(ui: &mut egui::Ui, n: &str, text: &str) {
    ui.add_space(4.0);
    ui.horizontal_top(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), Sense::hover());
        ui.painter().rect(r, 5.0, SURFACE, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, n, k::regular(11.0), TEXT_WEAK);
        ui.add(egui::Label::new(RichText::new(text).size(12.5).color(TEXT_2)).wrap());
    });
}

impl App {
    /// Pochettes d'une liste : mosaïque 2×2 s'il y en a 4, sinon une seule en plein cadre.
    /// Fond uni pendant le chargement, note de musique tant qu'aucune n'est arrivée.
    fn mosaic(&mut self, ui: &egui::Ui, r: Rect, ids: &[String], radius: u8) {
        ui.painter().rect_filled(r, radius, SURFACE_2);
        let c = r.center();
        let cells: [(Rect, CornerRadius); 4] = [
            (Rect::from_min_max(r.min, c), CornerRadius { nw: radius, ne: 0, sw: 0, se: 0 }),
            (Rect::from_min_max(egui::pos2(c.x, r.top()), egui::pos2(r.right(), c.y)), CornerRadius { nw: 0, ne: radius, sw: 0, se: 0 }),
            (Rect::from_min_max(egui::pos2(r.left(), c.y), egui::pos2(c.x, r.bottom())), CornerRadius { nw: 0, ne: 0, sw: radius, se: 0 }),
            (Rect::from_min_max(c, r.max), CornerRadius { nw: 0, ne: 0, sw: 0, se: radius }),
        ];
        let single = [(r, CornerRadius::same(radius))];
        let cells = if ids.len() >= 4 { &cells[..] } else { &single[..] };
        let mut any = false;
        for (id, (cell, cr)) in ids.iter().zip(cells) {
            let art = self.thumbs.thumb(id);
            let a = thumb_alpha(ui.ctx(), id, art.is_some());
            if let Some(art) = art {
                any = true;
                egui::Image::new(&art.tex).corner_radius(*cr).tint(Color32::from_white_alpha(a)).paint_at(ui, *cell);
            }
        }
        if !any {
            k::paint_icon_at(ui.painter(), r.shrink(r.width() * 0.32), Icon::Note, TEXT_FAINT);
        }
    }

    /// Tuile de la playlist enregistrée n° `i` : ses pochettes (ou un rond à sa couleur tant qu'elle n'a
    /// jamais été chargée), son nom et son nombre de titres
    fn playlist_tile(&mut self, ui: &mut egui::Ui, w: f32, i: usize) -> egui::Response {
        let Some(pl) = self.cfg.playlists.get(i).cloned() else { return ui.allocate_response(egui::Vec2::ZERO, Sense::hover()) };
        let name = pl.name.as_str();
        let c = if k::theme().colorful { k::pl_color(name) } else { k::accent() };
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 56.0), Sense::click());
        let hovered = resp.hovered();
        ui.painter().rect(rect, 10.0, if hovered { HOVER } else { k::panel_fill() }, Stroke::new(1.0, if hovered { k::BORDER_STRONG } else { BORDER }), egui::StrokeKind::Inside);
        let sq = Rect::from_min_size(rect.min + egui::vec2(8.0, 8.0), egui::vec2(40.0, 40.0));
        if pl.covers.is_empty() {
            k::gradient_pill(ui.painter(), sq, c, k::hue_shift(c, 40.0));
            k::paint_icon_at(ui.painter(), sq.shrink(12.0), Icon::List, Color32::from_white_alpha(230));
        } else if ui.is_rect_visible(rect) {
            self.mosaic(ui, sq, &pl.covers, 6);
        }
        let text_w = rect.right() - sq.right() - 44.0;
        let g = k::truncated(ui, name, k::bold(13.0), TEXT, text_w);
        let resp = if g.elided { resp.on_hover_text(name) } else { resp };
        match pl.count {
            Some(n) => {
                ui.painter().galley(egui::pos2(sq.right() + 12.0, rect.center().y - 16.0), g, TEXT);
                let sub = k::truncated(ui, &tracks_label(n as usize), k::regular(11.5), TEXT_WEAK, text_w);
                ui.painter().galley(egui::pos2(sq.right() + 12.0, rect.center().y + 2.0), sub, TEXT_WEAK);
            }
            None => {
                ui.painter().galley(egui::pos2(sq.right() + 12.0, rect.center().y - 8.0), g, TEXT);
            }
        }
        if hovered {
            let c2 = Rect::from_center_size(egui::pos2(rect.right() - 20.0, rect.center().y), egui::vec2(26.0, 26.0));
            ui.painter().circle_filled(c2.center(), 13.0, TEXT);
            k::paint_icon_at(ui.painter(), c2.shrink(8.5).translate(egui::vec2(1.0, 0.0)), Icon::Play, Color32::from_rgb(10, 10, 12));
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }
}

/// Point de préchargement : vert = prêt, accent pulsé = téléchargement, cercle = en attente
fn preload_dot(ui: &egui::Ui, at: egui::Pos2, r: f32, state: u8) {
    let p = ui.painter();
    match state {
        2 => {
            p.circle_filled(at, r, k::SUCCESS.gamma_multiply(0.8));
        }
        1 => {
            let t = ui.input(|i| i.time);
            let a = 0.35 + 0.45 * (0.5 + 0.5 * (t * 4.0).sin()) as f32;
            p.circle_filled(at, r, k::accent().gamma_multiply(a));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(60));
        }
        _ => {
            p.circle_stroke(at, r - 0.3, Stroke::new(1.0, TEXT_FAINT));
        }
    }
}

fn forget_offline_status() {
    UI.with(|u| u.borrow_mut().offline = None);
}

/// Fondu vers le fond sur le bord droit d'une rangée qui continue hors de la vue
fn fade_right(p: &egui::Painter, rect: Rect) {
    let end = Color32::from_rgba_unmultiplied(BG.r(), BG.g(), BG.b(), 215);
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), Color32::TRANSPARENT);
    mesh.colored_vertex(rect.right_top(), end);
    mesh.colored_vertex(rect.left_bottom(), Color32::TRANSPARENT);
    mesh.colored_vertex(rect.right_bottom(), end);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    p.add(mesh);
}

/// Dégradé horizontal arrondi (de `left` vers `right`)
fn horizontal_gradient(p: &egui::Painter, rect: Rect, left: Color32, right: Color32, radius: u8) {
    let r = radius as f32;
    let mut mesh = egui::Mesh::default();
    let inner = rect.shrink2(egui::vec2(0.0, 0.0));
    // Pas fins près des bords (coins arrondis), larges au milieu
    let w = inner.width();
    let mut xs: Vec<f32> = (0..=r as usize).map(|d| d as f32).collect();
    xs.extend((1..12).map(|i| r + (w - 2.0 * r) * i as f32 / 12.0));
    xs.extend((0..=r as usize).rev().map(|d| w - d as f32));
    for (i, off) in xs.iter().enumerate() {
        let t = off / w;
        let x = inner.left() + off;
        // Coins arrondis approximés : on rentre un peu en haut et en bas près des bords
        let dx = (x - inner.left()).min(inner.right() - x);
        let inset = if dx < r { r - (r * r - (r - dx).powi(2)).max(0.0).sqrt() } else { 0.0 };
        let c = k::mix(left, right, t);
        mesh.colored_vertex(egui::pos2(x, inner.top() + inset), c);
        mesh.colored_vertex(egui::pos2(x, inner.bottom() - inset), c);
        if i > 0 {
            let b = (i as u32) * 2;
            mesh.add_triangle(b - 2, b - 1, b);
            mesh.add_triangle(b - 1, b, b + 1);
        }
    }
    p.add(mesh);
}

/// Salutation selon l'heure locale
fn greeting() -> &'static str {
    match local_hour() {
        5..=11 => tr("Bonjour"),
        12..=17 => tr("Bon après-midi"),
        18..=22 => tr("Bonsoir"),
        _ => tr("Bonne nuit"),
    }
}

fn local_hour() -> u32 {
    #[cfg(windows)]
    {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
        t.wHour as u32
    }
    #[cfg(not(windows))]
    {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        ((secs / 3600) % 24) as u32
    }
}

/// Colonne centrée de largeur max `max_w` (pages Accueil et Réglages)
fn centered_column(ui: &mut egui::Ui, max_w: f32, top: f32, add: impl FnOnce(&mut egui::Ui)) {
    let avail = ui.available_width();
    let w = (avail - if avail < 400.0 { 32.0 } else { 64.0 }).min(max_w).max(200.0);
    let pad = ((avail - w) / 2.0).max(0.0);
    ui.add_space(top);
    ui.horizontal(|ui| {
        ui.add_space(pad);
        ui.vertical(|ui| {
            ui.set_width(w);
            add(ui);
        });
    });
    ui.add_space(28.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, title: &str) -> Item {
        Item::Track(Track { id: id.into(), title: title.into(), artist: "Artiste".into(), duration: None })
    }

    #[test]
    fn list_cache_filters_and_detects_changes() {
        let pl = Item::Playlist { title: "Mix".into(), url: "u".into(), subtitle: String::new(), thumb: None };
        let a = vec![track("1", "Alpha"), pl, track("2", "Beta")];
        let c = ListCache::build(&a, " be ");
        assert_eq!((c.visible.clone(), c.track_idx.clone(), c.n_tracks, c.shown_tracks), (vec![2], vec![0, 1, 1], 2, 1));
        assert!(c.fresh(&a, " be "));
        assert!(!c.fresh(&a, ""), "filtre changé");
        let b = vec![track("1", "Alpha"), track("3", "Gamma"), track("2", "Beta")];
        assert!(!c.fresh(&b, " be "), "autre liste");
        assert!(!c.fresh(&a[..2], " be "), "liste raccourcie");
    }

    fn timed(id: &str, secs: Option<f64>) -> Track {
        Track { id: id.into(), title: id.into(), artist: "x".into(), duration: secs }
    }

    #[test]
    fn totaux_et_pluriels() {
        assert_eq!(tracks_label(1), "1 titre");
        assert_eq!(tracks_label(2), "2 titres");
        assert_eq!(total_label(1973.0, 0, 10).as_deref(), Some("33 min"));
        assert_eq!(total_label(7500.0, 0, 30).as_deref(), Some("2 h 05"));
        assert_eq!(total_label(20.0, 0, 1).as_deref(), Some("1 min"));
        // Quelques durées inconnues : total partiel ; plus du quart, ou aucune durée : rien
        assert_eq!(total_label(600.0, 1, 4).as_deref(), Some("plus de 10 min"));
        assert_eq!(total_label(600.0, 2, 4), None);
        assert_eq!(total_label(0.0, 0, 3), None);
    }

    #[test]
    fn en_tete_de_liste() {
        let list: Vec<Item> = ["a", "b", "a", "c", "d", "e"].iter().map(|id| Item::Track(timed(id, Some(120.0)))).collect();
        let c = ListCache::build(&list, "");
        assert_eq!(c.mosaic, ["a", "b", "c", "d"], "4 premières pochettes différentes");
        assert_eq!(c.info(true), "6 titres · 12 min");
        // Filtre actif : le compteur et la durée sont ceux des titres affichés
        let c = ListCache::build(&list, "a");
        assert_eq!(c.info(true), "2 sur 6 titres · 4 min");
        assert_eq!(c.info(false), "2 sur 6 titres");
        // Moins de 4 pochettes différentes : une seule
        assert_eq!(ListCache::build(&list[..3], "").mosaic, ["a"]);
    }

    #[test]
    fn reste_de_la_file() {
        let q = [timed("a", Some(100.0)), timed("b", Some(200.0)), timed("c", None), timed("d", Some(60.0))];
        // Titre en cours au milieu : les titres passés et le titre en cours ne comptent pas
        assert_eq!(sum_rest(&q, 1), (60.0, 1));
        assert_eq!(sum_rest(&q, 0), (260.0, 1));
        assert_eq!(sum_rest(&q, 3), (0.0, 0));
        assert_eq!(sum_rest(&q, 9), (0.0, 0));
    }

    #[test]
    fn lettres_trouvees() {
        assert_eq!(k::find_ci("Musique 2026", "mus"), Some((0, 3)));
        assert_eq!(k::find_ci("Daily Music", "MUS"), Some((6, 9)));
        // Accents : octets de l'original, jamais au milieu d'un caractère
        assert_eq!(k::find_ci("Écoutés récemment", "éc"), Some((0, 3)));
        assert_eq!(k::find_ci("Été", "é"), Some((0, 2)));
        assert_eq!(k::find_ci("Ete", "é"), None);
        // « İ » (2 octets) devient « i̇ » (3 octets) en minuscules : la plage reste celle de l'original
        let (a, b) = k::find_ci("İstanbul", "i̇st").unwrap();
        assert_eq!(&"İstanbul"[a..b], "İst");
        assert_eq!(k::find_ci("abc", ""), None);
        assert_eq!(k::find_ci("abc", "abcd"), None);
    }

    #[test]
    fn toast_kinds() {
        assert!(toast_kind("Compte déconnecté.") == ToastKind::Info);
        assert!(toast_kind("Compte connecté. Bonne écoute !") == ToastKind::Success);
        assert!(toast_kind("Impossible d'ouvrir la fenêtre de connexion.") == ToastKind::Warn);
        assert!(toast_kind("Cache audio vidé.") == ToastKind::Info);
    }
}
