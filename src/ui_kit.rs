//! Système de design de EncoreTube, inspiré de Linear et Raycast :
//! fond quasi noir, surfaces sombres à bordure fine, police Inter, une seule couleur d'accent.
//! Tout est dessiné avec des formes simples (pas de shader).

use eframe::egui::{self, Color32, CornerRadius, Margin, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2};
use std::sync::Arc;

// ---------------------------------------------------------------- Couleurs
pub const BG: Color32 = Color32::from_rgb(8, 9, 10);
pub const SURFACE: Color32 = Color32::from_rgb(15, 16, 17);
pub const SURFACE_2: Color32 = Color32::from_rgb(22, 23, 26);
pub const HOVER: Color32 = Color32::from_rgb(28, 29, 33);
pub const SELECTED: Color32 = Color32::from_rgb(35, 36, 41);
pub const BORDER: Color32 = Color32::from_rgb(33, 34, 38);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(46, 47, 53);
pub const TEXT: Color32 = Color32::from_rgb(247, 248, 248);
pub const TEXT_2: Color32 = Color32::from_rgb(190, 192, 199);
pub const TEXT_WEAK: Color32 = Color32::from_rgb(138, 143, 152);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(125, 129, 138);
/// Couleurs de la marque (celles de l'icône « Note aurore »)
pub const PINK: Color32 = Color32::from_rgb(255, 92, 154);
pub const VIOLET: Color32 = Color32::from_rgb(139, 124, 246);
#[allow(dead_code)] // couleur de la marque, plus utilisée depuis le retrait des tuiles de l'accueil
pub const CYAN: Color32 = Color32::from_rgb(34, 211, 238);
/// Couleurs des playlists (comme les projets de Linear)
const PALETTE: [Color32; 7] = [
    Color32::from_rgb(255, 92, 154),
    Color32::from_rgb(139, 124, 246),
    Color32::from_rgb(91, 140, 255),
    Color32::from_rgb(34, 211, 238),
    Color32::from_rgb(52, 211, 153),
    Color32::from_rgb(251, 191, 36),
    Color32::from_rgb(251, 146, 60),
];
pub const SUCCESS: Color32 = Color32::from_rgb(76, 201, 130);
pub const WARNING: Color32 = Color32::from_rgb(240, 180, 90);

// ---------------------------------------------------------------- Thème (couleurs vivantes)

#[derive(Clone, Copy, PartialEq)]
pub struct Theme {
    /// Couleur d'accent (titre en cours, interrupteurs, sélection)
    pub accent: Color32,
    /// Dégradé des boutons principaux et de la barre de progression
    pub g1: Color32,
    pub g2: Color32,
    /// false = mode sobre (pas de dégradés ni de fond coloré)
    pub colorful: bool,
}

static THEME: std::sync::RwLock<Theme> = std::sync::RwLock::new(Theme { accent: VIOLET, g1: PINK, g2: VIOLET, colorful: true });

pub fn theme() -> Theme {
    *THEME.read().unwrap()
}

pub fn accent() -> Color32 {
    theme().accent
}

/// Change le thème (et les couleurs de sélection d'egui) seulement si besoin
pub fn set_theme(ctx: &egui::Context, t: Theme) {
    if theme() == t {
        return;
    }
    *THEME.write().unwrap() = t;
    ctx.global_style_mut(|s| {
        s.visuals.selection.bg_fill = t.accent.gamma_multiply(0.45);
        s.visuals.selection.stroke = Stroke::new(1.5, t.accent);
        s.visuals.text_cursor.stroke = Stroke::new(1.5, t.accent);
        s.visuals.hyperlink_color = t.accent;
    });
}

/// Fond des panneaux : légèrement transparent en mode coloré pour laisser passer l'ambiance
pub fn panel_fill() -> Color32 {
    if theme().colorful {
        Color32::from_rgba_unmultiplied(15, 16, 17, 205)
    } else {
        SURFACE
    }
}

/// Fond d'un élément sélectionné / en cours : teinté par l'accent en mode coloré
pub fn selected_fill() -> Color32 {
    let t = theme();
    if t.colorful { mix(SELECTED, t.accent, 0.16) } else { SELECTED }
}

/// Couleur stable d'une playlist, d'après son nom
pub fn pl_color(name: &str) -> Color32 {
    let h = name.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    PALETTE[(h as usize) % PALETTE.len()]
}

/// Transforme une couleur moyenne de pochette en accent vif et lisible sur fond sombre
pub fn vivid(r: f32, g: f32, b: f32) -> Color32 {
    let (h, s, _l) = rgb_to_hsl(r / 255.0, g / 255.0, b / 255.0);
    if s < 0.12 {
        return VIOLET; // pochette grise : couleur de la marque
    }
    hsl(h, s.clamp(0.6, 0.9), 0.66)
}

/// Fait tourner la teinte (pour le 2e ton des dégradés)
pub fn hue_shift(c: Color32, deg: f32) -> Color32 {
    let (h, s, l) = rgb_to_hsl(c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0);
    hsl((h + deg / 360.0).rem_euclid(1.0), s, l)
}

fn rgb_to_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if max == min {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h / 6.0, s, l)
}

fn hsl(h: f32, s: f32, l: f32) -> Color32 {
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f32| {
        t = t.rem_euclid(1.0);
        let v = if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        };
        (v * 255.0).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(f(h + 1.0 / 3.0), f(h), f(h - 1.0 / 3.0))
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// Un pas de transition de `a` vers `b` : chaque composante avance d'au moins 1, donc on arrive
/// exactement sur `b` (un simple mélange arrondi reste bloqué à 3 d'écart)
pub fn approach(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| {
        let d = y as f32 - x as f32;
        let step = d * t.clamp(0.0, 1.0);
        let step = if d != 0.0 && step.abs() < 1.0 { d.signum() } else { step.round() };
        (x as f32 + step) as u8
    };
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// Vrai si du texte sombre se lit mieux que du blanc sur cette couleur
fn is_light(c: Color32) -> bool {
    0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32 > 165.0
}

/// Pilule en dégradé horizontal (boutons, barres)
pub fn gradient_pill(p: &Painter, rect: Rect, c1: Color32, c2: Color32) {
    let r = rect.height() / 2.0;
    let cy = rect.center().y;
    if rect.width() <= rect.height() {
        p.circle_filled(rect.center(), r, c1);
        return;
    }
    p.circle_filled(egui::pos2(rect.left() + r, cy), r, c1);
    p.circle_filled(egui::pos2(rect.right() - r, cy), r, c2);
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(egui::pos2(rect.left() + r, rect.top()), c1);
    mesh.colored_vertex(egui::pos2(rect.right() - r, rect.top()), c2);
    mesh.colored_vertex(egui::pos2(rect.left() + r, rect.bottom()), c1);
    mesh.colored_vertex(egui::pos2(rect.right() - r, rect.bottom()), c2);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    p.add(Shape::mesh(mesh));
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Play,
    Pause,
    Prev,
    Next,
    Plus,
    Heart,
    HeartFill,
    Gear,
    Download,
    List,
    Search,
    Shuffle,
    Volume,
    Radio,
    Repeat,
    Stop,
    Check,
    Home,
    Queue,
    User,
    Bars,
    Close,
    Clock,
    RepeatOne,
    Lyrics,
    Mini,
    Moon,
    Back,
    Note,
}

// ---------------------------------------------------------------- Polices

pub fn regular(size: f32) -> egui::FontId {
    egui::FontId::proportional(size)
}

pub fn bold(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("bold".into()))
}

fn load_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("inter".into(), Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/Inter-Regular.ttf"))));
    fonts.font_data.insert("inter-sb".into(), Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/Inter-SemiBold.ttf"))));
    // Secours Windows : symboles, japonais, coréen
    let mut fallbacks = Vec::new();
    for (name, path) in [
        ("sym", "C:\\Windows\\Fonts\\seguisym.ttf"),
        ("jp", "C:\\Windows\\Fonts\\YuGothM.ttc"),
        ("kr", "C:\\Windows\\Fonts\\malgun.ttf"),
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
            fallbacks.push(name.to_string());
        }
    }
    let defaults = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    let mut normal = vec!["inter".to_string()];
    normal.extend(defaults.iter().cloned());
    normal.extend(fallbacks.iter().cloned());
    let mut strong = vec!["inter-sb".to_string()];
    strong.extend(normal.iter().cloned());
    fonts.families.insert(egui::FontFamily::Proportional, normal);
    fonts.families.insert(egui::FontFamily::Name("bold".into()), strong);
    ctx.set_fonts(fonts);
}

pub fn setup_style(ctx: &egui::Context) {
    load_fonts(ctx);
    ctx.global_style_mut(|s| {
        use egui::{FontFamily::Proportional, FontId, TextStyle};
        s.text_styles = [
            (TextStyle::Small, FontId::new(11.5, Proportional)),
            (TextStyle::Body, FontId::new(13.0, Proportional)),
            (TextStyle::Button, FontId::new(13.0, Proportional)),
            (TextStyle::Heading, FontId::new(20.0, Proportional)),
            (TextStyle::Monospace, FontId::new(12.0, egui::FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.window_margin = Margin::same(16);
        s.spacing.interact_size.y = 28.0;
        s.spacing.scroll.bar_width = 6.0;
        s.spacing.scroll.floating = true;

        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = BG;
        v.window_fill = SURFACE_2;
        v.window_stroke = Stroke::new(1.0, BORDER_STRONG);
        v.window_corner_radius = CornerRadius::same(12);
        v.window_shadow = egui::Shadow { offset: [0, 16], blur: 40, spread: 0, color: Color32::from_black_alpha(140) };
        v.popup_shadow = egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(120) };
        v.menu_corner_radius = CornerRadius::same(8);
        v.extreme_bg_color = SURFACE_2;
        v.faint_bg_color = SURFACE;
        v.weak_text_color = Some(TEXT_WEAK);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        v.widgets.noninteractive.bg_fill = SURFACE;
        for (w, fill) in [(&mut v.widgets.inactive, SURFACE_2), (&mut v.widgets.hovered, HOVER), (&mut v.widgets.active, SELECTED), (&mut v.widgets.open, HOVER)] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, BORDER);
            w.corner_radius = CornerRadius::same(6);
            w.fg_stroke = Stroke::new(1.5, TEXT);
            w.expansion = 0.0;
        }
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
        v.selection.bg_fill = VIOLET.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.5, VIOLET);
        v.text_cursor.stroke = Stroke::new(1.5, VIOLET);
        v.hyperlink_color = VIOLET;
    });
}

// ---------------------------------------------------------------- Surfaces

/// Carte : surface sombre, bordure fine, coins de 8 px
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(panel_fill())
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 4))
        .show(ui, add)
        .inner
}

pub fn hline(ui: &Ui, y: f32, x0: f32, x1: f32) {
    ui.painter().line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], Stroke::new(1.0, BORDER));
}

pub fn vertical_gradient(p: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    p.add(Shape::mesh(mesh));
}

/// Étiquette de section : petite, en capitales, discrète
pub fn section_label(ui: &mut Ui, text: &str) {
    ui.label(egui::RichText::new(text.to_uppercase()).font(bold(10.5)).color(TEXT_FAINT).extra_letter_spacing(0.6));
}

/// Touche de raccourci (style Raycast)
pub fn kbd(ui: &mut Ui, text: &str) {
    let galley = ui.painter().layout_no_wrap(text.to_string(), regular(11.0), TEXT_WEAK);
    let size = egui::vec2(galley.size().x + 10.0, 18.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect(rect, 4.0, SURFACE_2, Stroke::new(1.0, BORDER_STRONG), egui::StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, TEXT_WEAK);
}

pub fn truncated(ui: &Ui, text: &str, font: egui::FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(10.0));
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Comme `truncated`, avec la plage d'octets `hl` en gras (ignorée si elle ne tombe pas sur des caractères entiers)
pub fn truncated_hl(ui: &Ui, text: &str, hl: Option<(usize, usize)>, size: f32, color: Color32, width: f32) -> Arc<egui::Galley> {
    let Some((a, b)) = hl.filter(|&(a, b)| a < b && text.is_char_boundary(a) && text.is_char_boundary(b)) else {
        return truncated(ui, text, regular(size), color, width);
    };
    let mut job = egui::text::LayoutJob { break_on_newline: false, ..Default::default() };
    for (part, font) in [(&text[..a], regular(size)), (&text[a..b], bold(size)), (&text[b..], regular(size))] {
        job.append(part, 0.0, egui::TextFormat::simple(font, color));
    }
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(10.0));
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Début et fin (en octets de `text`) de la première occurrence de `query`, sans tenir compte de la casse.
/// On compare caractère par caractère : une minuscule peut ne pas avoir la longueur de sa majuscule.
pub fn find_ci(text: &str, query: &str) -> Option<(usize, usize)> {
    let q: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if q.is_empty() {
        return None;
    }
    text.char_indices().find_map(|(start, _)| {
        let mut qi = 0;
        for (off, ch) in text[start..].char_indices() {
            for lc in ch.to_lowercase() {
                if qi < q.len() && q.get(qi) != Some(&lc) {
                    return None;
                }
                qi += 1;
            }
            if qi >= q.len() {
                return Some((start, start + off + ch.len_utf8()));
            }
        }
        None
    })
}

// ---------------------------------------------------------------- Widgets

/// Bouton d'un panneau (file, paroles, mini-lecteur) : icône en accent sur fond teinté quand il est ouvert
pub fn icon_toggle(ui: &mut Ui, icon: Icon, size: f32, on: bool) -> Response {
    let (id, rect) = ui.allocate_space(egui::vec2(size, size));
    let resp = ui.interact(rect.expand(((HIT - size) / 2.0).max(0.0)), id, Sense::click());
    if on {
        ui.painter().rect_filled(rect, 6.0, selected_fill());
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, HOVER);
    }
    let col = if on { accent() } else if resp.hovered() { TEXT } else { TEXT_2 };
    paint_icon_at(ui.painter(), rect.shrink(size * 0.29), icon, col);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Filet vertical entre deux groupes de commandes
pub fn vsep(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(1.0, 20.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, BORDER_STRONG);
}

/// Pastille cliquable (sommaire des Réglages)
pub fn chip(ui: &mut Ui, label: &str) -> Response {
    let g = ui.painter().layout_no_wrap(label.to_string(), regular(12.0), TEXT_2);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(g.size().x + 22.0, 26.0), Sense::click());
    let hov = resp.hovered();
    ui.painter().rect(rect, 13.0, if hov { HOVER } else { panel_fill() }, Stroke::new(1.0, if hov { BORDER_STRONG } else { BORDER }), egui::StrokeKind::Inside);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, if hov { TEXT } else { TEXT_2 });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Élément de navigation de la barre latérale
pub fn nav_item(ui: &mut Ui, label: &str, icon: Option<Icon>, selected: bool) -> Response {
    nav_item_tinted(ui, label, icon, selected, None)
}

/// Élément de navigation avec icône colorée (playlists)
pub fn nav_item_tinted(ui: &mut Ui, label: &str, icon: Option<Icon>, selected: bool, tint: Option<Color32>) -> Response {
    let h = 30.0;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, 6.0, selected_fill());
    } else if resp.hovered() {
        p.rect_filled(rect, 6.0, HOVER);
    }
    let mut x = rect.left() + 10.0;
    if let Some(ic) = icon {
        let r = Rect::from_center_size(egui::pos2(x + 7.0, rect.center().y), egui::vec2(14.0, 14.0));
        let th = theme();
        let col = match tint {
            Some(c) if th.colorful => c,
            _ if selected && th.colorful => th.accent,
            _ if selected => TEXT,
            _ => TEXT_WEAK,
        };
        paint_icon_at(p, r, ic, col);
        x += 24.0;
    }
    let g = truncated(ui, label, regular(13.0), if selected { TEXT } else { TEXT_2 }, rect.right() - x - 8.0);
    ui.painter().galley(egui::pos2(x, rect.center().y - g.size().y / 2.0), g, TEXT);
    resp
}

/// Bouton : `primary` = pilule blanche (Raycast), sinon bouton discret à bordure. Libellé vide = icône seule
pub fn button(ui: &mut Ui, label: &str, icon: Option<Icon>, primary: bool) -> Response {
    let th = theme();
    let grad = primary && th.colorful;
    // Dégradé clair (pochette jaune, verte, cyan…) : texte sombre, sinon blanc
    let dark = Color32::from_rgb(12, 12, 14);
    let text_col = if grad { if is_light(mix(th.g1, th.g2, 0.5)) { dark } else { Color32::WHITE } } else if primary { dark } else { TEXT };
    let galley = ui.painter().layout_no_wrap(label.to_string(), bold(12.5), text_col);
    let icon_w = if icon.is_none() { 0.0 } else if label.is_empty() { 12.0 } else { 20.0 };
    let size = egui::vec2(galley.size().x + icon_w + 24.0, 30.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();
    let h = resp.hovered();
    let down = resp.is_pointer_button_down_on();
    if grad {
        // Appuyé : assombri ; survolé : éclairci
        let (to, k) = if down { (Color32::BLACK, 0.18) } else if h { (Color32::WHITE, 0.15) } else { (Color32::WHITE, 0.0) };
        gradient_pill(p, rect, mix(th.g1, to, k), mix(th.g2, to, k));
    } else if primary {
        p.rect_filled(rect, 15.0, if down { Color32::from_rgb(198, 199, 205) } else if h { Color32::from_rgb(225, 226, 230) } else { TEXT });
    } else {
        p.rect(rect, 6.0, if down { SELECTED } else if h { HOVER } else { SURFACE_2 }, Stroke::new(1.0, if h { BORDER_STRONG } else { BORDER }), egui::StrokeKind::Inside);
    }
    let mut x = rect.left() + 12.0;
    if let Some(ic) = icon {
        paint_icon_at(p, Rect::from_center_size(egui::pos2(x + 6.0, rect.center().y), egui::vec2(12.0, 12.0)), ic, text_col);
        x += icon_w;
    }
    p.galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, text_col);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Bouton grisé et inactif quand `enabled` est faux (action déjà en cours)
pub fn button_if(ui: &mut Ui, enabled: bool, label: &str, icon: Option<Icon>, primary: bool) -> Response {
    ui.add_enabled_ui(enabled, |ui| button(ui, label, icon, primary)).inner
}

/// Côté minimal de la zone cliquable d'un bouton icône
const HIT: f32 = 28.0;

/// Bouton icône seul (rond au survol). Zone cliquable d'au moins 28 px, dessin inchangé
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, color: Color32) -> Response {
    let (id, rect) = ui.allocate_space(egui::vec2(size, size));
    let resp = ui.interact(rect.expand(((HIT - size) / 2.0).max(0.0)), id, Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, if resp.is_pointer_button_down_on() { SELECTED } else { HOVER });
    }
    let col = if resp.hovered() && color == TEXT_WEAK { TEXT } else { color };
    paint_icon_at(ui.painter(), rect.shrink(size * 0.29), icon, col);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn play_button(ui: &mut Ui, playing: bool, size: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), Sense::click());
    let fill = if resp.is_pointer_button_down_on() { Color32::from_rgb(198, 199, 205) } else if resp.hovered() { Color32::from_rgb(225, 226, 230) } else { TEXT };
    ui.painter().circle_filled(rect.center(), size / 2.0, fill);
    let inner = rect.shrink(size * 0.32);
    let inner = if playing { inner } else { inner.translate(egui::vec2(size * 0.03, 0.0)) };
    paint_icon_at(ui.painter(), inner, if playing { Icon::Pause } else { Icon::Play }, Color32::from_rgb(10, 10, 12));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Barre fine (progression, volume, réglages) ; renvoie la valeur sous le pointeur
/// Barre en dégradé du thème (progression) ; couleur unie en mode sobre
pub fn slider_bar_themed(ui: &mut Ui, frac: f32, width: f32) -> (Response, f32) {
    let th = theme();
    if th.colorful {
        slider_impl(ui, frac, width, th.g1, Some(th.g2))
    } else {
        slider_impl(ui, frac, width, TEXT, None)
    }
}

pub fn slider_bar(ui: &mut Ui, frac: f32, width: f32, fill: Color32) -> (Response, f32) {
    slider_impl(ui, frac, width, fill, None)
}

fn slider_impl(ui: &mut Ui, frac: f32, width: f32, fill: Color32, fill2: Option<Color32>) -> (Response, f32) {
    // Zone de saisie de 22 px de haut autour d'une barre dessinée sur 14 px
    let (id, rect) = ui.allocate_space(egui::vec2(width.max(20.0), 14.0));
    let resp = ui.interact(rect.expand2(egui::vec2(0.0, 4.0)), id, Sense::click_and_drag());
    let active = resp.hovered() || resp.dragged();
    let rail = Rect::from_center_size(rect.center(), egui::vec2(rect.width(), 4.0));
    let mut value = frac.clamp(0.0, 1.0);
    if let Some(pos) = resp.interact_pointer_pos() {
        if resp.dragged() || resp.clicked() || resp.drag_started() {
            value = ((pos.x - rail.left()) / rail.width()).clamp(0.0, 1.0);
        }
    }
    let p = ui.painter();
    p.rect_filled(rail, 2.0, BORDER_STRONG);
    let filled = Rect::from_min_max(rail.min, egui::pos2(rail.left() + rail.width() * value, rail.bottom()));
    match fill2 {
        Some(c2) if filled.width() > 4.0 => gradient_pill(p, filled, fill, mix(fill, c2, (filled.width() / rail.width()).clamp(0.0, 1.0))),
        _ => {
            p.rect_filled(filled, 2.0, if active { fill } else { fill.gamma_multiply(0.85) });
        }
    }
    if active {
        p.circle_filled(egui::pos2(filled.right(), rail.center().y), 6.0, TEXT);
    }
    (resp.on_hover_cursor(egui::CursorIcon::PointingHand), value)
}

/// Interrupteur on/off
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(32.0, 18.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.12);
    let p = ui.painter();
    let bg = lerp(BORDER_STRONG, accent(), t);
    p.rect_filled(rect, 9.0, bg);
    let x = egui::lerp((rect.left() + 9.0)..=(rect.right() - 9.0), t);
    p.circle_filled(egui::pos2(x, rect.center().y), 7.0, TEXT);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Sélecteur à segments ; renvoie l'index cliqué. Avec une icône, le libellé passe en infobulle
pub fn segmented(ui: &mut Ui, options: &[(&str, Option<Icon>)], selected: usize) -> Option<usize> {
    let mut clicked = None;
    let font = regular(12.0);
    let widths: Vec<f32> = options
        .iter()
        .map(|(l, ic)| if ic.is_some() { 36.0 } else { ui.painter().layout_no_wrap(l.to_string(), font.clone(), TEXT).size().x + 18.0 })
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + 4.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total, 28.0), Sense::hover());
    ui.painter().rect(rect, 7.0, SURFACE_2, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
    let mut x = rect.left() + 2.0;
    for (i, ((label, icon), w)) in options.iter().zip(widths).enumerate() {
        let r = Rect::from_min_size(egui::pos2(x, rect.top() + 2.0), egui::vec2(w, 24.0));
        // Identifiant propre à chaque sélecteur (deux sélecteurs peuvent partager un libellé)
        let resp = ui.interact(r, ui.scope_id().with(("seg", rect.min.x as i32, rect.min.y as i32, i, *label)), Sense::click());
        let sel = i == selected;
        if sel {
            ui.painter().rect(r, 5.0, SELECTED, Stroke::new(1.0, BORDER_STRONG), egui::StrokeKind::Inside);
        } else if resp.hovered() {
            ui.painter().rect_filled(r, 5.0, HOVER);
        }
        let col = if sel { TEXT } else { TEXT_WEAK };
        let resp = if let Some(ic) = icon {
            paint_icon_at(ui.painter(), Rect::from_center_size(r.center(), egui::vec2(12.0, 12.0)), *ic, col);
            resp.on_hover_text(*label)
        } else {
            ui.painter().text(egui::pos2(r.left() + 9.0, r.center().y), egui::Align2::LEFT_CENTER, *label, font.clone(), col);
            resp
        };
        if resp.clicked() {
            clicked = Some(i);
        }
        x += w;
    }
    clicked
}

/// Ligne de réglage : titre + description à gauche, contrôle à droite.
/// La largeur du contrôle est mesurée (image précédente) ; s'il ne reste pas 200 px au texte, le contrôle passe dessous
pub fn setting_row(ui: &mut Ui, title: &str, desc: &str, control: impl FnOnce(&mut Ui)) {
    ui.add_space(8.0);
    let id = ui.scope_id().with(("setting-row", title));
    let ctrl_w = ui.ctx().data(|d| d.get_temp::<f32>(id)).unwrap_or(220.0);
    let text_w = ui.available_width() - ctrl_w - 12.0;
    let stacked = text_w < 200.0;
    let text = |ui: &mut Ui, w: f32| {
        ui.vertical(|ui| {
            ui.set_max_width(w);
            ui.label(egui::RichText::new(title).color(TEXT));
            if !desc.is_empty() {
                ui.add(egui::Label::new(egui::RichText::new(desc).size(12.0).color(TEXT_WEAK)).wrap());
            }
        });
    };
    let rtl = egui::Layout::right_to_left(egui::Align::Center);
    let used = if stacked {
        text(ui, ui.available_width());
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 30.0), rtl, control).response.rect.width()
    } else {
        ui.horizontal(|ui| {
            text(ui, text_w);
            ui.with_layout(rtl, control).response.rect.width()
        })
        .inner
    };
    // Borné : une mesure aberrante ne peut pas écraser le texte
    let used = used.clamp(40.0, 420.0);
    if (used - ctrl_w).abs() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(id, used));
        ui.ctx().request_repaint();
    }
    ui.add_space(8.0);
}

pub fn paint_icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), Sense::hover());
    paint_icon_at(ui.painter(), rect, icon, color);
}

fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

// ---------------------------------------------------------------- Icônes vectorielles (coordonnées 0..1)

pub fn paint_icon_at(p: &Painter, r: Rect, icon: Icon, c: Color32) {
    let at = |x: f32, y: f32| -> Pos2 { egui::pos2(r.left() + x * r.width(), r.top() + y * r.height()) };
    let w = (r.width() / 9.0).clamp(1.3, 2.2);
    let s = Stroke::new(w, c);
    let tri = |a: Pos2, b: Pos2, d: Pos2| Shape::convex_polygon(vec![a, b, d], c, Stroke::NONE);
    match icon {
        Icon::Play => {
            p.add(tri(at(0.15, 0.0), at(0.95, 0.5), at(0.15, 1.0)));
        }
        Icon::Pause => {
            p.rect_filled(Rect::from_min_max(at(0.14, 0.0), at(0.40, 1.0)), 1.5, c);
            p.rect_filled(Rect::from_min_max(at(0.60, 0.0), at(0.86, 1.0)), 1.5, c);
        }
        Icon::Prev => {
            p.rect_filled(Rect::from_min_max(at(0.05, 0.08), at(0.2, 0.92)), 1.0, c);
            p.add(tri(at(0.95, 0.08), at(0.25, 0.5), at(0.95, 0.92)));
        }
        Icon::Next => {
            p.add(tri(at(0.05, 0.08), at(0.75, 0.5), at(0.05, 0.92)));
            p.rect_filled(Rect::from_min_max(at(0.8, 0.08), at(0.95, 0.92)), 1.0, c);
        }
        Icon::Plus => {
            p.line_segment([at(0.5, 0.08), at(0.5, 0.92)], s);
            p.line_segment([at(0.08, 0.5), at(0.92, 0.5)], s);
        }
        Icon::Back => {
            p.line_segment([at(0.05, 0.5), at(0.95, 0.5)], s);
            p.line_segment([at(0.05, 0.5), at(0.42, 0.13)], s);
            p.line_segment([at(0.05, 0.5), at(0.42, 0.87)], s);
        }
        Icon::Close => {
            p.line_segment([at(0.15, 0.15), at(0.85, 0.85)], s);
            p.line_segment([at(0.85, 0.15), at(0.15, 0.85)], s);
        }
        Icon::Heart => {
            let pts: Vec<Pos2> = (0..=40)
                .map(|i| {
                    let t = i as f32 / 40.0 * std::f32::consts::TAU;
                    let x = 16.0 * t.sin().powi(3);
                    let y = 13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos();
                    at(0.5 + x / 34.0, 0.45 - y / 34.0)
                })
                .collect();
            p.add(Shape::closed_line(pts, s));
        }
        Icon::HeartFill => {
            let rr = r.width() * 0.25;
            p.circle_filled(at(0.29, 0.36), rr, c);
            p.circle_filled(at(0.71, 0.36), rr, c);
            p.add(tri(at(0.05, 0.43), at(0.95, 0.43), at(0.5, 0.95)));
        }
        Icon::Gear => {
            p.circle_stroke(r.center(), r.width() * 0.2, s);
            for k in 0..8 {
                let a = k as f32 / 8.0 * std::f32::consts::TAU;
                let v = Vec2::angled(a);
                p.line_segment([r.center() + v * r.width() * 0.32, r.center() + v * r.width() * 0.48], s);
            }
        }
        Icon::Download => {
            p.line_segment([at(0.5, 0.05), at(0.5, 0.68)], s);
            p.line_segment([at(0.25, 0.45), at(0.5, 0.7)], s);
            p.line_segment([at(0.75, 0.45), at(0.5, 0.7)], s);
            p.line_segment([at(0.1, 0.95), at(0.9, 0.95)], s);
        }
        Icon::List => {
            for y in [0.2, 0.5, 0.8] {
                p.circle_filled(at(0.08, y), w * 0.7, c);
                p.line_segment([at(0.28, y), at(0.95, y)], s);
            }
        }
        Icon::Queue => {
            for y in [0.15, 0.45] {
                p.line_segment([at(0.05, y), at(0.95, y)], s);
            }
            p.line_segment([at(0.05, 0.75), at(0.55, 0.75)], s);
            p.add(tri(at(0.68, 0.58), at(0.98, 0.78), at(0.68, 0.98)));
        }
        Icon::Clock => {
            p.circle_stroke(at(0.5, 0.5), r.width() * 0.45, s);
            p.line_segment([at(0.5, 0.5), at(0.5, 0.22)], s);
            p.line_segment([at(0.5, 0.5), at(0.7, 0.62)], s);
        }
        Icon::Search => {
            p.circle_stroke(at(0.42, 0.42), r.width() * 0.32, s);
            p.line_segment([at(0.66, 0.66), at(0.95, 0.95)], s);
        }
        Icon::Shuffle => {
            p.line_segment([at(0.05, 0.25), at(0.35, 0.25)], s);
            p.line_segment([at(0.35, 0.25), at(0.65, 0.75)], s);
            p.line_segment([at(0.65, 0.75), at(0.95, 0.75)], s);
            p.line_segment([at(0.05, 0.75), at(0.35, 0.75)], s);
            p.line_segment([at(0.35, 0.75), at(0.65, 0.25)], s);
            p.line_segment([at(0.65, 0.25), at(0.95, 0.25)], s);
            p.line_segment([at(0.8, 0.1), at(0.95, 0.25)], s);
            p.line_segment([at(0.8, 0.9), at(0.95, 0.75)], s);
        }
        Icon::Volume => {
            p.add(Shape::convex_polygon(vec![at(0.05, 0.35), at(0.25, 0.35), at(0.5, 0.1), at(0.5, 0.9), at(0.25, 0.65), at(0.05, 0.65)], c, Stroke::NONE));
            p.line_segment([at(0.68, 0.32), at(0.68, 0.68)], s);
            p.line_segment([at(0.86, 0.18), at(0.86, 0.82)], s);
        }
        Icon::Radio => {
            p.circle_filled(r.center(), r.width() * 0.12, c);
            p.circle_stroke(r.center(), r.width() * 0.3, s);
            p.circle_stroke(r.center(), r.width() * 0.48, Stroke::new(w, c.gamma_multiply(0.6)));
        }
        Icon::Repeat => {
            p.line_segment([at(0.1, 0.35), at(0.85, 0.35)], s);
            p.line_segment([at(0.68, 0.15), at(0.9, 0.35)], s);
            p.line_segment([at(0.9, 0.65), at(0.15, 0.65)], s);
            p.line_segment([at(0.32, 0.85), at(0.1, 0.65)], s);
        }
        Icon::RepeatOne => {
            // Flèches écartées, « 1 » au milieu
            p.line_segment([at(0.05, 0.2), at(0.85, 0.2)], s);
            p.line_segment([at(0.7, 0.04), at(0.9, 0.2)], s);
            p.line_segment([at(0.95, 0.8), at(0.15, 0.8)], s);
            p.line_segment([at(0.3, 0.96), at(0.1, 0.8)], s);
            p.text(at(0.5, 0.52), egui::Align2::CENTER_CENTER, "1", bold(r.height() * 0.55), c);
        }
        Icon::Moon => {
            // Croissant : un disque, creusé par un second décalé
            let c0 = at(0.46, 0.52);
            let rr = r.width() * 0.4;
            let mut pts = vec![];
            for k in 0..=24 {
                let a = std::f32::consts::PI * (0.2 + 1.6 * k as f32 / 24.0);
                pts.push(c0 + egui::vec2(a.cos(), a.sin()) * rr);
            }
            let c1 = c0 + egui::vec2(rr * 0.55, -rr * 0.35);
            let r1 = rr * 0.78;
            let start = (pts[24] - c1).angle();
            let end = (pts[0] - c1).angle();
            let mut span = end - start;
            if span > 0.0 {
                span -= std::f32::consts::TAU;
            }
            for k in 1..24 {
                let a = start + span * k as f32 / 24.0;
                pts.push(c1 + egui::vec2(a.cos(), a.sin()) * r1);
            }
            pts.push(pts[0]);
            p.add(egui::Shape::line(pts, s));
        }
        Icon::Mini => {
            // Fenêtre avec une petite fenêtre en bas à droite
            p.rect_stroke(Rect::from_min_max(at(0.06, 0.14), at(0.94, 0.86)), 2.0, s, egui::StrokeKind::Middle);
            p.rect_filled(Rect::from_min_max(at(0.5, 0.5), at(0.82, 0.74)), 1.5, c);
        }
        Icon::Lyrics => {
            // Bulle de texte avec trois lignes
            p.rect_stroke(Rect::from_min_max(at(0.08, 0.12), at(0.92, 0.72)), 2.5, s, egui::StrokeKind::Middle);
            p.line_segment([at(0.3, 0.72), at(0.22, 0.92)], s);
            p.line_segment([at(0.26, 0.32), at(0.74, 0.32)], s);
            p.line_segment([at(0.26, 0.52), at(0.6, 0.52)], s);
        }
        Icon::Stop => {
            p.rect_filled(r.shrink(r.width() * 0.16), 2.0, c);
        }
        Icon::Check => {
            p.line_segment([at(0.08, 0.55), at(0.38, 0.85)], s);
            p.line_segment([at(0.38, 0.85), at(0.92, 0.18)], s);
        }
        Icon::Home => {
            p.line_segment([at(0.05, 0.48), at(0.5, 0.08)], s);
            p.line_segment([at(0.5, 0.08), at(0.95, 0.48)], s);
            p.add(Shape::closed_line(vec![at(0.18, 0.4), at(0.18, 0.95), at(0.82, 0.95), at(0.82, 0.4)], s));
        }
        Icon::User => {
            p.circle_stroke(at(0.5, 0.3), r.width() * 0.22, s);
            p.add(Shape::line(
                (0..=16).map(|i| {
                    let a = std::f32::consts::PI * (i as f32 / 16.0);
                    at(0.5 - 0.42 * a.cos(), 0.98 - 0.36 * a.sin())
                }).collect(),
                s,
            ));
        }
        Icon::Note => {
            // Note de musique fixe (pochette pas encore chargée)
            p.circle_filled(at(0.34, 0.78), r.width() * 0.17, c);
            p.line_segment([at(0.5, 0.78), at(0.5, 0.1)], s);
            p.line_segment([at(0.5, 0.1), at(0.8, 0.3)], s);
        }
        Icon::Bars => {
            // Égaliseur animé : réservé au titre en cours
            let t = p.ctx().input(|i| i.time) as f32;
            for (k, x) in [0.15, 0.5, 0.85].iter().enumerate() {
                let h = 0.35 + 0.6 * (0.5 + 0.5 * (t * 5.0 + k as f32 * 1.7).sin());
                p.rect_filled(Rect::from_min_max(at(x - 0.12, 1.0 - h), at(x + 0.12, 1.0)), 1.0, c);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La transition de couleur atteint exactement la cible, puis ne bouge plus
    #[test]
    fn approach_converges() {
        let pairs = [
            (VIOLET, PINK),
            (PINK, CYAN),
            (Color32::from_rgb(0, 0, 0), Color32::from_rgb(255, 255, 255)),
            (Color32::from_rgb(255, 255, 255), Color32::from_rgb(0, 0, 0)),
            (Color32::from_rgb(10, 200, 30), Color32::from_rgb(13, 197, 31)),
            (Color32::from_rgb(1, 2, 3), Color32::from_rgb(1, 2, 3)),
        ];
        for (from, to) in pairs {
            let (mut c, mut steps) = (from, 0);
            while c != to {
                c = approach(c, to, 0.14);
                steps += 1;
                assert!(steps < 100, "{from:?} -> {to:?} bloqué sur {c:?}");
            }
            assert_eq!(approach(c, to, 0.14), to);
        }
    }

    #[test]
    fn dark_text_on_light_gradient() {
        assert!(is_light(Color32::from_rgb(246, 246, 90)));
        assert!(!is_light(VIOLET) && !is_light(PINK));
    }
}
