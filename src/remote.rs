//! Télécommande locale (panneau Kestrel) : état du lecteur et quelques actions, une ligne JSON par message.
//! Écoute sur 127.0.0.1 seulement. Le premier message doit être HELLO : une page web, qui commence
//! forcément par « GET / HTTP » ou « POST … », est donc raccrochée avant de pouvoir envoyer quoi que ce soit.

use crate::player::{Cmd, Shared};
use crate::ytdlp::{Item, Track, Ytdlp};
use crate::{config, ytapi, Job};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PORT: u16 = 47393;
const HELLO: &str = "encoretube-remote 1";
/// Playlist « Titres likés » du compte
const LIKED: &str = "LM";
const MAX_CLIENTS: usize = 3;

/// Copie de ce que l'interface connaît. Fenêtre cachée, l'interface ne tourne plus : la télécommande s'en passe.
#[derive(Default)]
struct Mirror {
    playlists: Vec<(String, String)>,
    crossfade: f32,
    volume: f32,
    /// Volume changé d'ici, pas encore écrit sur le disque
    volume_at: Option<Instant>,
    liked: HashSet<String>,
    /// Dernier message pour le panneau (échec d'une action)
    note: String,
    loading: String,
}

pub struct Remote {
    tx: Sender<Cmd>,
    jobs: Sender<Job>,
    shared: Arc<Mutex<Shared>>,
    api: Arc<ytapi::YtApi>,
    yt: Arc<Ytdlp>,
    wake: Box<dyn Fn() + Send + Sync>,
    m: Mutex<Mirror>,
    pub demo: Mutex<Option<Shared>>,
    clients: AtomicUsize,
    /// Un j'aime est en route vers YouTube : les suivants sont ignorés
    liking: std::sync::atomic::AtomicBool,
}

impl Remote {
    pub fn spawn(tx: Sender<Cmd>, jobs: Sender<Job>, shared: Arc<Mutex<Shared>>, api: Arc<ytapi::YtApi>, yt: Arc<Ytdlp>, wake: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        let r = Arc::new(Self { tx, jobs, shared, api, yt, wake: Box::new(wake), m: Mutex::default(), demo: Mutex::new(None), clients: AtomicUsize::new(0), liking: Default::default() });
        match TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], PORT))) {
            Ok(l) => {
                let me = r.clone();
                std::thread::spawn(move || {
                    for s in l.incoming().flatten() {
                        if me.clients.load(Ordering::Relaxed) >= MAX_CLIENTS {
                            continue;
                        }
                        me.clients.fetch_add(1, Ordering::Relaxed);
                        let me = me.clone();
                        std::thread::spawn(move || {
                            let _ = me.serve(s);
                            me.keep_volume(Duration::ZERO);
                            me.clients.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                });
            }
            Err(_) => config::log("Télécommande : port 47393 déjà utilisé, Kestrel ne pourra pas se connecter"),
        }
        r
    }

    /// Appelé par l'interface à chaque image : ne copie que ce qui a changé
    pub fn sync(&self, playlists: &[config::SavedPlaylist], crossfade: f32, volume: f32) {
        let mut m = self.m.lock().unwrap();
        m.crossfade = crossfade;
        m.volume = volume;
        if m.playlists.len() != playlists.len() || m.playlists.iter().zip(playlists).any(|(a, b)| a.0 != b.name || a.1 != b.url) {
            m.playlists = playlists.iter().map(|p| (p.name.clone(), p.url.clone())).collect();
        }
    }
    /// Fondu et volume actuels : à la fermeture, l'interface restée cachée n'a pas forcément vu les derniers
    pub fn levels(&self) -> (f32, f32) {
        let m = self.m.lock().unwrap();
        (m.crossfade, m.volume)
    }
    /// Écrit le volume une fois le curseur posé, pas à chaque pas
    fn keep_volume(&self, calm: Duration) {
        let v = {
            let mut m = self.m.lock().unwrap();
            if !m.volume_at.is_some_and(|t| t.elapsed() >= calm) {
                return;
            }
            m.volume_at = None;
            m.volume
        };
        config::patch("volume", v);
    }
    pub fn set_liked(&self, id: &str, on: bool) {
        let mut m = self.m.lock().unwrap();
        if on { m.liked.insert(id.to_string()); } else { m.liked.remove(id); }
    }
    pub fn add_liked(&self, ids: &[String]) {
        self.m.lock().unwrap().liked.extend(ids.iter().cloned());
    }
    pub fn clear_liked(&self) {
        self.m.lock().unwrap().liked.clear();
    }

    fn state(&self) -> Value {
        let st = self.demo.lock().unwrap().clone().unwrap_or_else(|| self.shared.lock().unwrap().clone());
        let m = self.m.lock().unwrap();
        let cur = st.index.and_then(|i| st.queue.get(i));
        let next: Vec<Value> = st.index.map(|i| {
            st.queue.iter().enumerate().skip(i + 1).take(40).map(|(k, t)| json!({ "i": k, "id": t.id, "title": t.title, "artist": t.artist, "dur": t.duration })).collect()
        }).unwrap_or_default();
        json!({
            "id": cur.map(|t| &t.id), "title": cur.map(|t| &t.title), "artist": cur.map(|t| &t.artist),
            "liked": cur.is_some_and(|t| m.liked.contains(&t.id)), "account": self.yt.has_cookies(),
            "next": next, "crossfade": m.crossfade, "volume": (m.volume * 100.0).round() as i64, "loading": m.loading, "note": m.note,
            "playlists": m.playlists.iter().map(|(n, u)| json!({ "name": n, "url": u })).collect::<Vec<_>>(),
        })
    }

    fn serve(self: &Arc<Self>, mut s: TcpStream) -> std::io::Result<()> {
        s.set_read_timeout(Some(Duration::from_secs(2)))?;
        s.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut buf: Vec<u8> = Vec::new();
        let mut hello = false;
        let mut last = Value::Null;
        let mut sent = Instant::now();
        loop {
            let mut b = [0u8; 4096];
            match s.read(&mut b) {
                Ok(0) => return Ok(()),
                Ok(n) => buf.extend_from_slice(&b[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) => return Err(e),
            }
            if buf.len() > 16 * 1024 || (!hello && !buf.is_empty() && !HELLO.as_bytes().starts_with(&buf[..buf.len().min(HELLO.len())])) {
                return Ok(());
            }
            while let Some(i) = buf.iter().position(|c| *c == b'\n') {
                let line: Vec<u8> = buf.drain(..=i).collect();
                let line = String::from_utf8_lossy(&line);
                if !hello {
                    if line.trim() != HELLO {
                        return Ok(());
                    }
                    hello = true;
                    s.set_read_timeout(Some(Duration::from_millis(250)))?;
                } else if let Ok(v) = serde_json::from_str(&line) {
                    self.command(&v);
                }
            }
            if !hello {
                return Ok(()); // rien d'utile en 2 s
            }
            self.keep_volume(Duration::from_millis(700));
            let st = self.state();
            // Une ligne au moins toutes les 5 s : le panneau sait que la liaison vit
            if st != last || sent.elapsed() > Duration::from_secs(5) {
                writeln!(s, "{st}")?;
                last = st;
                sent = Instant::now();
            }
        }
    }

    fn say(&self, msg: &str) {
        self.m.lock().unwrap().note = msg.to_string();
    }

    fn command(self: &Arc<Self>, v: &Value) {
        self.say("");
        let id = v["id"].as_str().unwrap_or_default().to_string();
        match v["t"].as_str().unwrap_or_default() {
            // Seulement le titre en cours : c'est le seul cœur affiché sur le panneau
            "like" => {
                let on = v["on"].as_bool().unwrap_or(false);
                let current = { let s = self.shared.lock().unwrap(); s.index.and_then(|i| s.queue.get(i)).is_some_and(|t| t.id == id) };
                // Un seul à la fois : des messages en rafale ne créent pas un fil chacun
                if !current || self.liking.swap(true, Ordering::Relaxed) {
                    return;
                }
                self.set_liked(&id, on);
                let me = self.clone();
                std::thread::spawn(move || {
                    match me.api.like(&id, on) {
                        Ok(()) => { let _ = me.jobs.send(Job::RemoteLiked(id, on)); (me.wake)(); }
                        Err(e) => { me.set_liked(&id, !on); me.say(&e); }
                    }
                    me.liking.store(false, Ordering::Relaxed);
                });
            }
            // La file a pu bouger depuis l'affichage : on vérifie que c'est bien ce titre-là
            "jump" => {
                let i = v["i"].as_u64().unwrap_or(u64::MAX) as usize;
                if self.shared.lock().unwrap().queue.get(i).is_some_and(|t| t.id == id) {
                    let _ = self.tx.send(Cmd::JumpTo(i));
                }
            }
            "crossfade" => {
                let s = ((v["v"].as_f64().unwrap_or(0.0) as f32).clamp(0.0, 12.0) * 2.0).round() / 2.0;
                self.m.lock().unwrap().crossfade = s;
                let _ = self.tx.send(Cmd::SetCrossfade(s));
                config::patch("crossfade_secs", s);
                let _ = self.jobs.send(Job::RemoteCrossfade(s));
                (self.wake)();
            }
            "volume" => {
                let Some(p) = v["v"].as_f64() else { return };
                let x = (p as f32 / 100.0).clamp(0.0, 1.0);
                {
                    let mut m = self.m.lock().unwrap();
                    m.volume = x;
                    m.volume_at = Some(Instant::now());
                }
                let _ = self.tx.send(Cmd::SetVolume(x));
                let _ = self.jobs.send(Job::RemoteVolume(x));
                (self.wake)();
            }
            "playlist" => {
                let url = v["url"].as_str().unwrap_or_default().to_string();
                let shuffle = v["shuffle"].as_bool().unwrap_or(false);
                let name = {
                    let mut m = self.m.lock().unwrap();
                    // Rien que les playlists déjà enregistrées dans EncoreTube, et une à la fois
                    let name = if url == LIKED { Some("Titres likés".to_string()) } else { m.playlists.iter().find(|p| p.1 == url).map(|p| p.0.clone()) };
                    match name { Some(n) if m.loading.is_empty() => { m.loading = n.clone(); n } _ => return }
                };
                let me = self.clone();
                std::thread::spawn(move || {
                    let r = if url == LIKED { crate::liked_tracks(&me.api, &me.yt) } else { crate::playlist_items(&me.api, &me.yt, &url) };
                    me.m.lock().unwrap().loading.clear();
                    let mut t: Vec<Track> = match r {
                        Ok(items) => items.into_iter().filter_map(|i| if let Item::Track(t) = i { Some(t) } else { None }).collect(),
                        Err(e) => return me.say(e.trim_start_matches(crate::ytdlp::PAUSE)),
                    };
                    if t.is_empty() {
                        return me.say(&format!("« {name} » est vide"));
                    }
                    if shuffle { crate::shuffle(&mut t); }
                    let _ = me.tx.send(Cmd::PlayList(t, 0));
                    if shuffle { let _ = me.tx.send(Cmd::SetShuffled(true)); }
                });
            }
            _ => {}
        }
    }
}
