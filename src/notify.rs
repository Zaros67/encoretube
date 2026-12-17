//! Notification Windows au changement de titre (seulement si la fenêtre n'est pas au premier plan).

use crate::ytdlp::Track;

#[cfg(windows)]
const AUMID: &str = "ZarosEncoreTube";

/// La fenêtre principale est-elle au premier plan ?
pub fn window_in_front(hwnd: Option<isize>) -> bool {
    #[cfg(windows)]
    {
        let Some(h) = hwnd else { return false };
        let fg = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        fg as isize == h
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        true
    }
}

/// Enregistre le nom et l'icône affichés dans les notifications (une fois par lancement)
#[cfg(windows)]
fn register() {
    use std::os::windows::process::CommandExt;
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let icon = crate::config::base_dir().join("icon.png");
        if !icon.exists() {
            let _ = std::fs::write(&icon, include_bytes!("../assets/icon64.png"));
        }
        let key = format!(r"HKCU\Software\Classes\AppUserModelId\{AUMID}");
        for (name, val) in [("DisplayName", "EncoreTube".to_string()), ("IconUri", icon.display().to_string())] {
            let _ = std::process::Command::new("reg")
                .creation_flags(0x0800_0000)
                .args(["add", &key, "/v", name, "/t", "REG_SZ", "/d", &val, "/f"])
                .output();
        }
    });
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Affiche « Titre — Artiste » dans une notification silencieuse (en arrière-plan)
pub fn track(t: &Track) {
    let (title, artist) = (escape(&t.title), escape(&t.artist));
    std::thread::spawn(move || {
        #[cfg(windows)]
        {
            use windows::core::HSTRING;
            use windows::Data::Xml::Dom::XmlDocument;
            use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
            register();
            let xml = format!(
                r#"<toast><visual><binding template="ToastGeneric"><text>{title}</text><text>{artist}</text></binding></visual><audio silent="true"/></toast>"#
            );
            let r = (|| -> windows::core::Result<()> {
                let doc = XmlDocument::new()?;
                doc.LoadXml(&HSTRING::from(xml))?;
                let toast = ToastNotification::CreateToastNotification(&doc)?;
                ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?.Show(&toast)
            })();
            if let Err(e) = r {
                crate::config::log(&format!("Notification impossible : {e}"));
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (title, artist);
        }
    });
}
