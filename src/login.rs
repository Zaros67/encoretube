//! Fenêtre « Se connecter avec Google » : un petit processus à part (lancé avec `--login`)
//! qui affiche la connexion Google dans WebView2, récupère la session YouTube et écrit
//! cookies.txt, puis se ferme. La mémoire du navigateur est libérée à la fermeture.
//! Avec `--silent` en plus : même chose sans rien afficher, pour renouveler cookies.txt
//! depuis la session gardée par la fenêtre (dossier webview).

use std::process::{Child, Command};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

const LOGIN_URL: &str = "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F";

const MUSIC_URL: &str = "https://music.youtube.com/";
const HEADER: &str = "# Netscape HTTP Cookie File\n# Écrit par EncoreTube (connexion Google)\n\n";

/// Durée maximale du renouvellement silencieux
const SILENT_LIMIT: Duration = Duration::from_secs(20);
/// Délai minimal entre deux renouvellements silencieux
const SILENT_GAP: Duration = Duration::from_secs(600);
/// Le même après une panne (réseau, délai dépassé) : la session n'a pas été refusée
const RETRY_GAP: Duration = Duration::from_secs(60);

// Codes de sortie du processus de connexion
pub const OK: i32 = 0;
/// YouTube ou Google refuse la session
const REFUSED: i32 = 1;
/// Réseau, délai dépassé, fenêtre fermée…
const FAILED: i32 = 2;

// --- Côté appli : lancement du processus de connexion -----------------------

/// Présent tant que webview doit être effacé (déconnexion) : rien ne le rouvre avant
const WIPE_MARKER: &str = "webview.a-effacer";

/// Processus de connexion en cours (fenêtre ou silencieux) : jamais deux à la fois
static CHILD: Mutex<Option<Child>> = Mutex::new(None);
/// Dernier renouvellement silencieux : fin et code de sortie. Verrou tenu pendant toute la
/// tentative (ne jamais le prendre depuis l'interface).
static LAST: Mutex<Option<(Instant, i32)>> = Mutex::new(None);

/// cookies.txt vient-il de la fenêtre de connexion ? Une session de l'extension ou d'un
/// export manuel peut être celle d'un autre compte : le silencieux ne la remplace pas.
fn from_window() -> bool {
    std::fs::read_to_string(crate::config::base_dir().join("cookies.txt")).is_ok_and(|t| is_window_file(&t))
}

fn is_window_file(text: &str) -> bool {
    text.starts_with(HEADER)
}

fn kill(slot: &mut Option<Child>) -> bool {
    let Some(mut c) = slot.take() else { return false };
    let _ = c.kill();
    let _ = c.wait();
    true
}

/// Arrête la connexion en cours ; false s'il n'y en avait pas
pub fn stop() -> bool {
    kill(&mut CHILD.lock().unwrap())
}

/// Lance le processus de connexion et renvoie son identifiant. La fenêtre passe avant un
/// silencieux en cours ; un silencieux ne dérange jamais la fenêtre.
pub fn spawn(silent: bool) -> std::io::Result<u32> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("--login");
    let mut slot = CHILD.lock().unwrap();
    if silent {
        // Vérifié sous le verrou : une déconnexion ne peut pas passer entre les deux
        if slot.is_some() || !from_window() {
            return Err(std::io::Error::other("renouvellement impossible"));
        }
        cmd.arg("--silent");
    }
    kill(&mut slot);
    let child = cmd.spawn()?;
    let id = child.id();
    *slot = Some(child);
    Ok(id)
}

/// Attend la fin du processus `id` et renvoie son code de sortie ; None s'il a été arrêté
pub fn wait(id: u32, limit: Duration) -> Option<i32> {
    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(250));
        let mut slot = CHILD.lock().unwrap();
        // Arrêté ou remplacé entre-temps
        let c = slot.as_mut().filter(|c| c.id() == id)?;
        if let Ok(Some(status)) = c.try_wait() {
            *slot = None;
            return status.code();
        }
        if start.elapsed() > limit {
            kill(&mut slot);
            crate::config::log("Connexion échouée (silencieux) : processus bloqué, arrêté");
            return None;
        }
    }
}

/// Renouvelle cookies.txt en silence (bloquant : jamais depuis l'interface). true si une
/// session neuve est en place depuis `since`, le début de la requête refusée. `reason` :
/// ce qui le demande, pour le journal seulement.
pub fn refresh(since: Instant, reason: &str) -> bool {
    if std::env::var("YTM_DEMO").is_ok() {
        return false;
    }
    let mut last = LAST.lock().unwrap();
    if let Some(r) = recent_result(*last, since) {
        return r;
    }
    let Ok(id) = spawn(true) else { return false };
    crate::config::log(&format!("Renouvellement silencieux lancé : {reason}"));
    let code = wait(id, SILENT_LIMIT + Duration::from_secs(15)).unwrap_or(FAILED);
    *last = Some((Instant::now(), code));
    code == OK
}

/// Réponse sans nouvelle tentative : une autre requête vient de le faire, ou c'est trop tôt
fn recent_result(last: Option<(Instant, i32)>, since: Instant) -> Option<bool> {
    let (end, code) = last?;
    if end >= since {
        return Some(code == OK);
    }
    let gap = if code == FAILED { RETRY_GAP } else { SILENT_GAP };
    (end.elapsed() < gap).then_some(false)
}

/// Efface webview s'il est marqué « à effacer » ; false tant qu'il en reste quelque chose
fn wipe_webview() -> bool {
    wipe_marked(&crate::config::base_dir())
}

fn wipe_marked(dir: &std::path::Path) -> bool {
    let (marker, webview) = (dir.join(WIPE_MARKER), dir.join("webview"));
    if matches!(marker.try_exists(), Ok(false)) {
        return true;
    }
    let _ = std::fs::remove_dir_all(&webview);
    // Marqueur retiré en dernier : un effacement interrompu reprendra
    matches!(webview.try_exists(), Ok(false)) && std::fs::remove_file(&marker).is_ok()
}

/// Déconnexion : arrête tout renouvellement, puis efface la session
pub fn erase_session() {
    let mut slot = CHILD.lock().unwrap();
    kill(&mut slot);
    let dir = crate::config::base_dir();
    crate::cookies::erase(&dir.join("cookies.txt"));
    let _ = std::fs::remove_file(dir.join("cookies.check.txt"));
    let _ = std::fs::remove_dir_all(dir.join("cookies-ytdlp"));
    if let Err(e) = std::fs::write(dir.join(WIPE_MARKER), "") {
        crate::config::log(&format!("Déconnexion : marqueur d'effacement impossible à écrire : {e}"));
        let _ = std::fs::remove_dir_all(dir.join("webview"));
    }
    drop(slot);
    // Effacement hors du fil de l'interface (le dossier peut être gros). Toujours sous le
    // verrou de CHILD et jamais avec une connexion en cours : une reconnexion lancée entre-temps
    // efface elle-même ce qui reste (marqueur), puis crée son dossier neuf, que rien ne touche.
    // shortcut: « Se connecter » cliqué pendant l'effacement attend sa fin (verrou) ; passer à
    // un renommage du dossier si cette attente se voit
    std::thread::spawn(move || {
        for i in 0..=20 {
            if i > 0 {
                // WebView2 met un instant à lâcher ses fichiers après l'arrêt du silencieux
                std::thread::sleep(Duration::from_millis(250));
            }
            let slot = CHILD.lock().unwrap();
            if slot.is_some() {
                return; // nouvelle connexion : c'est elle qui finit d'effacer
            }
            if wipe_webview() {
                return;
            }
        }
        crate::config::log("Déconnexion : dossier webview pas entièrement effacé, à finir à la prochaine connexion");
    });
}

// --- Côté processus de connexion --------------------------------------------

const DONE_HTML: &str = r#"<!doctype html><html><body style="margin:0;height:100vh;display:flex;align-items:center;justify-content:center;background:#120a24;font-family:Segoe UI,system-ui,sans-serif;color:#f2f2f7">
<div style="text-align:center"><div style="font-size:44px">✓</div><h2 style="margin:8px 0">Compte connecté</h2><p style="color:#a8a8b8">Cette fenêtre va se fermer…</p></div></body></html>"#;

struct LoginApp {
    ctx: wry::WebContext,
    window: Option<Window>,
    webview: Option<wry::WebView>,
    last_check: Instant,
    done_at: Option<Instant>,
    success: bool,
    error: Option<String>,
    /// Vérification en cours auprès de YouTube (résultat attendu sur ce canal)
    verifying: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    /// Ancienne session refusée par Google : déjà effacée une fois
    cleared: bool,
    /// Pas de nouvelle vérification avant cet instant
    next_verify: Instant,
    /// Renouvellement sans affichage
    silent: bool,
    started: Instant,
    /// Silencieux : adresses des pages entièrement chargées
    pages: Option<std::sync::mpsc::Receiver<String>>,
    loaded: bool,
    /// Silencieux : refus de YouTube ou Google (et non une panne)
    refused: bool,
}

/// Lance la fenêtre ; renvoie le code de sortie (`OK` si cookies.txt a été écrit)
pub fn run(icon: Vec<u8>, silent: bool) -> i32 {
    let source = if silent { "silencieux" } else { "fenêtre" };
    if silent {
        // WebView2 peut se bloquer à la création : jamais de processus invisible oublié
        std::thread::spawn(|| {
            std::thread::sleep(SILENT_LIMIT + Duration::from_secs(10));
            let _ = std::fs::remove_file(crate::config::base_dir().join("cookies.check.txt"));
            crate::config::log("Connexion échouée (silencieux) : WebView2 bloqué");
            std::process::exit(FAILED);
        });
    }
    // Déconnexion pas finie : l'ancien compte ne doit pas revenir
    let start = Instant::now();
    while !wipe_webview() {
        if start.elapsed() > Duration::from_secs(10) {
            crate::config::log(&format!("Connexion échouée ({source}) : ancienne session impossible à effacer (dossier webview)"));
            return FAILED;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let event_loop = match EventLoop::new() {
        Ok(e) => e,
        Err(e) => {
            crate::config::log(&format!("Connexion échouée ({source}) : boucle d'évènements impossible : {e}"));
            return FAILED;
        }
    };
    let mut app = LoginApp {
        ctx: wry::WebContext::new(Some(crate::config::base_dir().join("webview"))),
        window: None,
        webview: None,
        last_check: Instant::now(),
        done_at: None,
        success: false,
        error: None,
        verifying: None,
        cleared: false,
        next_verify: Instant::now(),
        silent,
        started: Instant::now(),
        pages: None,
        loaded: false,
        refused: false,
    };
    ICON.with(|i| *i.borrow_mut() = icon);
    let _ = event_loop.run_app(&mut app);
    if app.success {
        crate::config::log(&format!("Connexion réussie ({source})"));
    } else {
        let _ = std::fs::remove_file(crate::config::base_dir().join("cookies.check.txt"));
        crate::config::log(&format!("Connexion échouée ({source}) : {}", app.error.as_deref().unwrap_or("fenêtre fermée avant la fin")));
    }
    match (app.success, app.refused) {
        (true, _) => OK,
        (_, true) => REFUSED,
        _ => FAILED,
    }
}

thread_local! {
    static ICON: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl ApplicationHandler for LoginApp {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let icon = ICON.with(|i| winit::window::Icon::from_rgba(i.borrow().clone(), 32, 32).ok());
        let attrs = Window::default_attributes()
            .with_title("Connexion à YouTube Music")
            .with_inner_size(LogicalSize::new(500.0, 720.0))
            .with_window_icon(icon)
            .with_visible(!self.silent)
            .with_active(!self.silent);
        #[cfg(windows)]
        let attrs = winit::platform::windows::WindowAttributesExtWindows::with_skip_taskbar(attrs, self.silent);
        let window = match el.create_window(attrs) {
            Ok(w) => w,
            Err(e) => {
                self.error = Some(e.to_string());
                el.exit();
                return;
            }
        };
        let mut builder = wry::WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_url(if self.silent { MUSIC_URL } else { LOGIN_URL })
            .with_focused(!self.silent);
        if self.silent {
            let (tx, rx) = std::sync::mpsc::channel();
            self.pages = Some(rx);
            builder = builder.with_on_page_load_handler(move |event, url| {
                if matches!(event, wry::PageLoadEvent::Finished) {
                    let _ = tx.send(url);
                }
            });
        }
        match builder.build(&window) {
            Ok(wv) => self.webview = Some(wv),
            Err(e) => {
                self.error = Some(format!("WebView2 indisponible : {e}"));
                el.exit();
                return;
            }
        }
        self.window = Some(window);
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                if let Some(wv) = &self.webview {
                    let _ = wv.set_bounds(wry::Rect {
                        position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                        size: wry::dpi::PhysicalSize::new(size.width, size.height).into(),
                    });
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if self.silent && !self.silent_step() {
            el.exit();
            return;
        }
        if let Some(t) = self.done_at {
            if t.elapsed() > Duration::from_millis(1600) {
                el.exit();
            }
        } else if let Some(rx) = &self.verifying {
            // Erreur réseau (pas un refus de YouTube) : on n'empêche pas la connexion
            // (sauf en silencieux : il ne remplace cookies.txt que par une session acceptée)
            let strict = self.silent;
            let r = rx.try_recv().map(|r| r.or_else(|e| if strict || e.contains("refuse") { Err(e) } else { Ok(()) }));
            match r {
                Ok(Ok(())) => {
                    self.verifying = None;
                    let dir = crate::config::base_dir();
                    if self.silent && !from_window() {
                        // Déconnexion ou session de l'extension arrivée entre-temps
                        self.error = Some("cookies.txt a changé entre-temps".into());
                        el.exit();
                    } else if !std::fs::read_to_string(dir.join("cookies.check.txt")).is_ok_and(|t| crate::cookies::write(&dir.join("cookies.txt"), &t)) {
                        self.error = Some("cookies.txt impossible à écrire".into());
                        self.next_verify = Instant::now() + Duration::from_secs(5);
                    } else {
                        let _ = std::fs::remove_file(dir.join("cookies.check.txt"));
                        self.success = true;
                        if self.silent {
                            el.exit();
                            return;
                        }
                        self.done_at = Some(Instant::now());
                        if let Some(wv) = &self.webview {
                            let _ = wv.load_html(DONE_HTML);
                        }
                    }
                }
                Ok(Err(e)) => {
                    self.verifying = None;
                    let _ = std::fs::remove_file(crate::config::base_dir().join("cookies.check.txt"));
                    self.error = Some(format!("session non validée ({e})"));
                    // Vieille session gardée par la fenêtre : on l'efface pour une vraie connexion
                    if self.silent {
                        // Panne réseau : nouvel essai dans 5 s ; refus : on passe par Google
                        if e.contains("refuse la connexion") {
                            self.silent_google(el);
                        }
                    } else if !self.cleared {
                        self.cleared = true;
                        if let Some(wv) = &self.webview {
                            let _ = wv.clear_all_browsing_data();
                            let _ = wv.load_url(LOGIN_URL);
                        }
                    }
                    self.next_verify = Instant::now() + Duration::from_secs(5);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(_) => self.verifying = None,
            }
        } else if self.last_check.elapsed() > Duration::from_millis(800) && Instant::now() >= self.next_verify {
            self.last_check = Instant::now();
            if let Some(wv) = &self.webview {
                // Seulement une fois la connexion terminée (retour sur YouTube Music),
                // pour ne rien vérifier au milieu de la page Google
                let on_ytm = wv.url().map(|u| u.starts_with("https://music.youtube.com")).unwrap_or(false);
                if on_ytm && (self.loaded || !self.silent) {
                    if let Ok(cookies) = wv.cookies() {
                        let check = crate::config::base_dir().join("cookies.check.txt");
                        if write_cookies(&cookies, &check) {
                            let (tx, rx) = std::sync::mpsc::channel();
                            std::thread::spawn(move || {
                                let _ = tx.send(crate::ytapi::YtApi::new(check).check_session());
                            });
                            self.verifying = Some(rx);
                        } else if self.silent {
                            self.error = Some("session YouTube absente de la fenêtre".into());
                            self.silent_google(el);
                        }
                    }
                }
            }
        }
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(300)));
    }
}

impl LoginApp {
    /// Suivi du mode silencieux ; false = abandon
    fn silent_step(&mut self) -> bool {
        while let Some(url) = self.pages.as_ref().and_then(|p| p.try_recv().ok()) {
            if url.starts_with("https://accounts.google.com") {
                self.error = Some("Google demande une vraie connexion".into());
                self.refused = true;
                return false;
            }
            // Laisse à la page le temps de renouveler ses cookies
            self.loaded = true;
            self.next_verify = Instant::now() + Duration::from_secs(3);
        }
        if self.started.elapsed() > SILENT_LIMIT {
            self.error.get_or_insert_with(|| "délai dépassé".into());
            return false;
        }
        true
    }

    /// Session YouTube périmée : Google peut la recréer tout seul si son compte est encore
    /// ouvert dans la fenêtre. Sans rien effacer ; au deuxième refus, on abandonne.
    fn silent_google(&mut self, el: &ActiveEventLoop) {
        if self.cleared {
            self.refused = true;
            el.exit();
        } else {
            self.cleared = true;
            self.loaded = false;
            if let Some(wv) = &self.webview {
                let _ = wv.load_url(LOGIN_URL);
            }
        }
    }
}

/// Écrit `path` (cookies.txt, format Netscape) si la session YouTube est complète
fn write_cookies(all: &[wry::cookie::Cookie<'static>], path: &std::path::Path) -> bool {
    let yt: Vec<_> = all.iter().filter(|c| c.domain().map(|d| d.ends_with("youtube.com")).unwrap_or(false)).collect();
    let names: Vec<&str> = yt.iter().map(|c| c.name()).collect();
    if !crate::ytdlp::names_complete(&names) {
        return false;
    }
    let far = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + 365 * 86_400;
    let mut out = String::from(HEADER);
    for c in yt {
        let d = c.domain().unwrap_or("youtube.com");
        let domain = if d.starts_with('.') { d.to_string() } else { format!(".{d}") };
        let expiry = c.expires_datetime().map(|t| t.unix_timestamp()).unwrap_or(far);
        let prefix = if c.http_only().unwrap_or(false) { "#HttpOnly_" } else { "" };
        out.push_str(&format!(
            "{prefix}{domain}\tTRUE\t{}\t{}\t{expiry}\t{}\t{}\n",
            c.path().unwrap_or("/"),
            if c.secure().unwrap_or(false) { "TRUE" } else { "FALSE" },
            c.name(),
            c.value()
        ));
    }
    std::fs::write(path, out).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frein_du_silencieux() {
        let before = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        let end = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        let after = Instant::now();
        assert_eq!(recent_result(None, after), None);
        // Requête partie avant le renouvellement : elle profite de son résultat
        assert_eq!(recent_result(Some((end, OK)), before), Some(true));
        assert_eq!(recent_result(Some((end, REFUSED)), before), Some(false));
        // Refusée malgré la session neuve : pas de nouvelle tentative avant 10 min
        assert_eq!(recent_result(Some((end, OK)), after), Some(false));
        // Deux minutes après : un refus bloque encore, une panne réseau non
        if let Some(old) = after.checked_sub(Duration::from_secs(120)) {
            assert_eq!(recent_result(Some((old, REFUSED)), after), Some(false));
            assert_eq!(recent_result(Some((old, FAILED)), after), None);
        }
    }

    #[test]
    fn effacement_marque() {
        let dir = std::env::temp_dir().join(format!("encoretube-wipe-{}", std::process::id()));
        let file = dir.join("webview").join("session");
        std::fs::create_dir_all(dir.join("webview")).unwrap();
        std::fs::write(&file, "x").unwrap();
        // Sans marqueur : on ne touche à rien
        assert!(wipe_marked(&dir) && file.exists());
        std::fs::write(dir.join(WIPE_MARKER), "").unwrap();
        // Fichier encore tenu (partage interdit) : pas fini, le marqueur reste
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
            assert!(!wipe_marked(&dir) && dir.join(WIPE_MARKER).exists());
            drop(held);
        }
        assert!(wipe_marked(&dir) && !dir.join("webview").exists() && !dir.join(WIPE_MARKER).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn source_de_la_session() {
        assert!(is_window_file(&format!("{HEADER}.youtube.com\tTRUE\n")));
        assert!(!is_window_file("# Netscape HTTP Cookie File\n# Écrit par EncoreTube (extension EncoreTube Connect)\n\n"));
        assert!(!is_window_file(""));
    }
}
