//! Fenêtre « Se connecter avec Google » : un petit processus à part (lancé avec `--login`)
//! qui affiche la connexion Google dans WebView2, récupère la session YouTube et écrit
//! cookies.txt, puis se ferme. La mémoire du navigateur est libérée à la fermeture.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

const LOGIN_URL: &str = "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F";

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
}

/// Lance la fenêtre ; renvoie true si cookies.txt a été écrit
pub fn run(icon: Vec<u8>) -> bool {
    let event_loop = match EventLoop::new() {
        Ok(e) => e,
        Err(e) => {
            crate::config::log(&format!("Connexion : boucle d'évènements impossible : {e}"));
            return false;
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
    };
    ICON.with(|i| *i.borrow_mut() = icon);
    let _ = event_loop.run_app(&mut app);
    if let Some(e) = app.error {
        crate::config::log(&format!("Connexion : {e}"));
    }
    app.success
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
            .with_window_icon(icon);
        let window = match el.create_window(attrs) {
            Ok(w) => w,
            Err(e) => {
                self.error = Some(e.to_string());
                el.exit();
                return;
            }
        };
        match wry::WebViewBuilder::new_with_web_context(&mut self.ctx).with_url(LOGIN_URL).build(&window) {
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
        if let Some(t) = self.done_at {
            if t.elapsed() > Duration::from_millis(1600) {
                el.exit();
            }
        } else if let Some(rx) = &self.verifying {
            // Erreur réseau (pas un refus de YouTube) : on n'empêche pas la connexion
            let r = rx.try_recv().map(|r| r.or_else(|e| if e.contains("refuse") { Err(e) } else { Ok(()) }));
            match r {
                Ok(Ok(())) => {
                    self.verifying = None;
                    let dir = crate::config::base_dir();
                    if std::fs::rename(dir.join("cookies.check.txt"), dir.join("cookies.txt")).is_ok() {
                        self.success = true;
                        self.done_at = Some(Instant::now());
                        if let Some(wv) = &self.webview {
                            let _ = wv.load_html(DONE_HTML);
                        }
                    }
                }
                Ok(Err(e)) => {
                    self.verifying = None;
                    let _ = std::fs::remove_file(crate::config::base_dir().join("cookies.check.txt"));
                    crate::config::log(&format!("Connexion : session refusée par YouTube ({e})"));
                    // Vieille session gardée par la fenêtre : on l'efface pour une vraie connexion
                    if !self.cleared {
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
                if on_ytm {
                    if let Ok(cookies) = wv.cookies() {
                        let check = crate::config::base_dir().join("cookies.check.txt");
                        if write_cookies(&cookies, &check) {
                            let (tx, rx) = std::sync::mpsc::channel();
                            std::thread::spawn(move || {
                                let _ = tx.send(crate::ytapi::YtApi::new(check).check_session());
                            });
                            self.verifying = Some(rx);
                        }
                    }
                }
            }
        }
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(300)));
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
    let mut out = String::from("# Netscape HTTP Cookie File\n# Écrit par EncoreTube (connexion Google)\n\n");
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
