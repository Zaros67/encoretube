//! Écoute hors ligne : les playlists téléchargées à la demande, dans `offline\` à côté de
//! l'appli. Ce dossier n'est jamais touché par le nettoyage du cache.
//! Un seul fil télécharge, un titre à la fois, avec une pause entre deux.

use crate::i18n::{tr, trf};
use crate::ytdlp::{Track, Ytdlp};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// Clé des « Titres likés » (les autres listes ont leur adresse pour clé)
pub const LIKED: &str = "liked";
/// Attente entre deux vrais téléchargements (frein anti-blocage)
const PAUSE_BETWEEN: Duration = Duration::from_secs(4);
/// Échecs de suite avant d'abandonner (plus de réseau, disque plein…)
const MAX_FAILURES: u32 = 3;

#[derive(Clone, Serialize, Deserialize)]
pub struct Saved {
    pub key: String,
    pub name: String,
    pub tracks: Vec<Track>,
}

struct Job {
    id: u64,
    key: String,
    done: usize,
    total: usize,
}

#[derive(Default)]
struct State {
    lists: Vec<Saved>,
    /// Titres présents sur le disque → taille en octets
    have: HashMap<String, u64>,
    queue: VecDeque<String>,
    job: Option<Job>,
    next_job: u64,
    /// Titres refusés (retirés, réservés) : essayés en dernier la fois suivante
    skipped: HashSet<String>,
    working: bool,
    message: Option<String>,
}

#[derive(PartialEq, Debug)]
pub enum Status {
    None,
    Queued,
    Running { done: usize, total: usize },
    /// Gardée sur le disque ; `missing` : titres affichés pas encore téléchargés
    Saved { missing: usize },
}

pub struct Offline {
    dir: PathBuf,
    /// État lu par l'interface à chaque image : jamais d'accès disque sous ce verrou
    state: Arc<Mutex<State>>,
    /// Ordre des écritures sur le disque (mise en place, suppression, index). Toujours pris
    /// avant `state`, jamais par l'affichage.
    io: Arc<Mutex<()>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Fichiers d'un titre gardé (pas le `.part` d'une copie en cours : il est à celui qui copie)
fn remove_files(dir: &Path, id: &str) {
    for ext in ["m4a", "json", "jpg"] {
        let _ = std::fs::remove_file(dir.join(format!("{id}.{ext}")));
    }
}

/// Écrit l'index tel qu'il est à cet instant (à appeler sans tenir `state`)
fn save_index(dir: &Path, state: &Mutex<State>, io: &Mutex<()>) {
    let _io = lock(io);
    let json = serde_json::to_string(&lock(state).lists);
    let _ = std::fs::create_dir_all(dir);
    if let Ok(json) = json {
        crate::config::write_atomic(&dir.join("index.json"), &json);
    }
}

impl Offline {
    pub fn new(base: &Path) -> Self {
        let dir = base.join("offline");
        let mut state = State::default();
        state.lists = std::fs::read_to_string(dir.join("index.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "m4a") && p.with_extension("json").exists() {
                if let (Some(id), Ok(m)) = (p.file_stem().and_then(|s| s.to_str()), e.metadata()) {
                    state.have.insert(id.to_string(), m.len());
                }
            }
        }
        Self { dir, state: Arc::new(Mutex::new(state)), io: Default::default() }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn file(&self, id: &str, ext: &str) -> PathBuf {
        self.dir.join(format!("{id}.{ext}"))
    }

    /// Fichier audio du titre, s'il est gardé sur le disque
    pub fn path(&self, id: &str) -> Option<PathBuf> {
        self.lock().have.contains_key(id).then(|| self.file(id, "m4a"))
    }

    /// Titres lisibles sans réseau d'une liste gardée
    pub fn tracks(&self, key: &str) -> Vec<Track> {
        let s = self.lock();
        s.lists.iter().find(|l| l.key == key).map(|l| l.tracks.iter().filter(|t| s.have.contains_key(&t.id)).cloned().collect()).unwrap_or_default()
    }

    pub fn status(&self, key: &str, shown: &[Track]) -> Status {
        let s = self.lock();
        match &s.job {
            Some(j) if j.key == key => Status::Running { done: j.done, total: j.total },
            _ if s.queue.iter().any(|k| k == key) => Status::Queued,
            _ if s.lists.iter().any(|l| l.key == key) => Status::Saved { missing: shown.iter().filter(|t| !s.have.contains_key(&t.id)).count() },
            _ => Status::None,
        }
    }

    /// Listes gardées : (clé, nom, titres sur le disque, titres au total, octets)
    pub fn summary(&self) -> Vec<(String, String, usize, usize, u64)> {
        let s = self.lock();
        s.lists
            .iter()
            .map(|l| {
                let sizes: Vec<u64> = l.tracks.iter().filter_map(|t| s.have.get(&t.id).copied()).collect();
                (l.key.clone(), l.name.clone(), sizes.len(), l.tracks.len(), sizes.iter().sum())
            })
            .collect()
    }

    /// Message de fin (ou d'arrêt) d'un téléchargement, à afficher une fois
    pub fn take_message(&self) -> Option<String> {
        self.lock().message.take()
    }

    /// Ajoute la liste à la file d'attente ; vrai s'il faut lancer le fil de téléchargement
    fn enqueue(&self, key: &str, name: &str, mut tracks: Vec<Track>) -> bool {
        let start = {
            let mut s = self.lock();
            // Mise à jour d'une liste déjà gardée : les titres sortis de la playlist restent
            if let Some(i) = s.lists.iter().position(|l| l.key == key) {
                let known: HashSet<String> = tracks.iter().map(|t| t.id.clone()).collect();
                let old = s.lists.remove(i);
                tracks.extend(old.tracks.into_iter().filter(|t| !known.contains(&t.id) && s.have.contains_key(&t.id)));
            }
            s.lists.push(Saved { key: key.to_string(), name: name.to_string(), tracks });
            let running = s.job.as_ref().is_some_and(|j| j.key == key);
            if !running && !s.queue.iter().any(|k| k == key) {
                s.queue.push_back(key.to_string());
            }
            !std::mem::replace(&mut s.working, true)
        };
        self.save();
        start
    }

    /// Arrête ou retire de la file d'attente (les titres déjà téléchargés restent)
    pub fn cancel(&self, key: &str) {
        let mut s = self.lock();
        s.queue.retain(|k| k != key);
        if s.job.as_ref().is_some_and(|j| j.key == key) {
            s.job = None;
        }
    }

    /// Supprime la liste et ses fichiers (sauf les titres communs avec une autre liste)
    /// Rend la main tout de suite (appelée par l'interface) : la liste disparaît aussitôt de
    /// l'état, les fichiers et l'index sont traités dans un fil à part.
    pub fn delete(&self, key: &str) {
        self.cancel(key);
        let gone: Vec<String> = {
            let mut s = self.lock();
            let Some(i) = s.lists.iter().position(|l| l.key == key) else { return };
            let list = s.lists.remove(i);
            let gone: Vec<String> = list.tracks.into_iter().map(|t| t.id).filter(|id| !s.lists.iter().any(|l| l.tracks.iter().any(|x| &x.id == id))).collect();
            for id in &gone {
                s.have.remove(id);
            }
            gone
        };
        let (dir, state, io) = (self.dir.clone(), self.state.clone(), self.io.clone());
        std::thread::spawn(move || {
            for id in gone {
                let _io = lock(&io);
                // Retéléchargé entre-temps (liste redemandée) : ces fichiers-là sont les nouveaux
                if !lock(&state).have.contains_key(&id) {
                    remove_files(&dir, &id);
                }
            }
            save_index(&dir, &state, &io);
        });
    }

    /// Fichier illisible : on l'oublie, il sera retéléchargé
    pub fn forget(&self, id: &str) {
        self.remove_files(id);
    }

    /// Retire le titre de l'état, puis ses fichiers (hors du verrou d'état)
    fn remove_files(&self, id: &str) {
        let _io = lock(&self.io);
        self.lock().have.remove(id);
        remove_files(&self.dir, id);
    }

    fn save(&self) {
        save_index(&self.dir, &self.state, &self.io);
    }

    /// Liste suivante à télécharger : (numéro du travail, clé, nom, titres)
    fn next_list(&self) -> Option<(u64, Saved)> {
        let mut s = self.lock();
        loop {
            let Some(key) = s.queue.pop_front() else {
                s.working = false;
                return None;
            };
            let Some(list) = s.lists.iter().find(|l| l.key == key).cloned() else { continue };
            s.next_job += 1;
            let done = list.tracks.iter().filter(|t| s.have.contains_key(&t.id)).count();
            s.job = Some(Job { id: s.next_job, key, done, total: list.tracks.len() });
            return Some((s.next_job, list));
        }
    }

    fn active(&self, job: u64) -> bool {
        self.lock().job.as_ref().is_some_and(|j| j.id == job)
    }

    /// Copie le titre du cache vers `offline\`, sauf si le travail a été annulé entre-temps.
    /// L'analyse (.json) est écrite en dernier : sans elle, le fichier ne compte pas.
    fn keep(&self, job: u64, id: &str, audio: &Path) -> std::io::Result<()> {
        if !self.active(job) {
            return Ok(());
        }
        std::fs::create_dir_all(&self.dir)?;
        // La copie (longue) se fait sans aucun verrou, dans un fichier provisoire
        let part = self.file(id, "part");
        let kept = std::fs::copy(audio, &part).and_then(|len| {
            let _io = lock(&self.io);
            std::fs::rename(&part, self.file(id, "m4a"))?;
            std::fs::copy(audio.with_extension("json"), self.file(id, "json"))?;
            // Travail annulé ou titre retiré pendant la copie : il ne doit pas réapparaître
            let mut s = self.lock();
            let wanted = s.job.as_ref().is_some_and(|j| j.id == job) && s.lists.iter().any(|l| l.tracks.iter().any(|t| t.id == id));
            if wanted {
                s.have.insert(id.to_string(), len);
                if let Some(j) = s.job.as_mut() {
                    j.done += 1;
                }
            }
            Ok(wanted)
        });
        // Échec ou annulation : rien ne reste sur le disque
        if !matches!(kept, Ok(true)) {
            let _io = lock(&self.io);
            let _ = std::fs::remove_file(&part);
            if !self.lock().have.contains_key(id) {
                remove_files(&self.dir, id);
            }
        }
        kept.map(|_| ())
    }

    /// Pochette : seulement si le titre est toujours gardé
    fn keep_art(&self, id: &str, jpg: &[u8]) {
        let _io = lock(&self.io);
        if self.lock().have.contains_key(id) {
            let _ = std::fs::write(self.file(id, "jpg"), jpg);
        }
    }

    fn finish(&self, job: u64, message: String) {
        let mut s = self.lock();
        if s.job.as_ref().is_some_and(|j| j.id == job) {
            s.job = None;
            s.message = Some(message);
        }
    }
}

/// Demande le téléchargement d'une liste (les demandes se suivent, jamais en parallèle)
pub fn download(yt: &Arc<Ytdlp>, api: &Arc<crate::ytapi::YtApi>, key: &str, name: &str, tracks: Vec<Track>, repaint: impl Fn() + Send + 'static) {
    // Demande de l'utilisateur : on réessaie même après des refus Premium
    yt.premium_retry();
    if yt.offline.enqueue(key, name, tracks) {
        let (yt, api) = (yt.clone(), api.clone());
        std::thread::spawn(move || {
            while let Some((job, list)) = yt.offline.next_list() {
                run(&yt, &api, job, &list, &repaint);
                repaint();
            }
        });
    }
}

fn run(yt: &Ytdlp, api: &crate::ytapi::YtApi, job: u64, list: &Saved, repaint: &dyn Fn()) {
    let off = &yt.offline;
    let (mut failed, mut in_a_row) = (0usize, 0u32);
    let mut tracks: Vec<&Track> = list.tracks.iter().collect();
    {
        let s = off.lock();
        tracks.sort_by_key(|t| s.skipped.contains(&t.id));
    }
    for t in tracks {
        if off.path(&t.id).is_some() {
            continue;
        }
        loop {
            // Outils pas prêts ou pause imposée par YouTube : on attend
            while off.active(job) && (!yt.is_ready() || yt.cooldown_left().is_some()) {
                repaint();
                std::thread::sleep(Duration::from_secs(1));
            }
            if !off.active(job) {
                return;
            }
            let cached = yt.cache_dir().join(format!("{}.m4a", t.id));
            let had;
            let result = {
                // Le lecteur et ce fil ne sollicitent jamais YouTube en même temps.
                // `try_write` : attendre ici ne doit pas retenir le lecteur.
                let _alone = loop {
                    match yt.gate.try_write() {
                        Ok(g) => break g,
                        Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
                        Err(std::sync::TryLockError::WouldBlock) if off.active(job) => std::thread::sleep(Duration::from_millis(300)),
                        Err(_) => return,
                    }
                };
                had = cached.exists() && cached.with_extension("json").exists();
                crate::player::fetch_track(yt, api, &t.id, Some((&t.title, &t.artist, t.duration)))
            };
            // Analyse après avoir rendu la main au lecteur (elle ne touche pas à YouTube)
            let result = result.inspect(|p| {
                crate::audio_cache::analysis_of(p);
            });
            let kept = match result {
                Err(e) if e.starts_with(crate::ytdlp::PAUSE) => continue,
                Err(e) => Err(e),
                Ok(p) => {
                    let kept = off.keep(job, &t.id, &p).map_err(|e| e.to_string());
                    // Copie faite : le cache n'a pas à garder un double (sauf titre déjà écouté)
                    if kept.is_ok() && !had && p.starts_with(yt.cache_dir()) {
                        let _ = std::fs::remove_file(&p);
                        let _ = std::fs::remove_file(p.with_extension("json"));
                    }
                    kept
                }
            };
            match kept {
                Ok(()) => {
                    in_a_row = 0;
                    // Pochette pour l'affichage sans réseau
                    if off.path(&t.id).is_some() {
                        if let Some(jpg) = crate::thumbs::fetch_jpg(&t.id) {
                            off.keep_art(&t.id, &jpg);
                        }
                    }
                }
                Err(e) => {
                    crate::config::log(&format!("hors ligne {} : {e}", t.id));
                    failed += 1;
                    // Titre refusé à lui seul : on continue. Sinon (réseau, disque) : on compte.
                    let this_track = crate::ytdlp::is_premium_only(&e) || e.contains("unavailable") || e.contains("not available");
                    if this_track {
                        off.lock().skipped.insert(t.id.clone());
                    } else {
                        in_a_row += 1;
                    }
                    if yt.premium_hold() || in_a_row >= MAX_FAILURES {
                        // Ces refus ne doivent pas bloquer la lecture
                        yt.premium_retry();
                        off.finish(job, trf("Téléchargement de « {} » interrompu : {}", &[&list.name, &e]));
                        return;
                    }
                }
            }
            repaint();
            if !had {
                std::thread::sleep(PAUSE_BETWEEN);
            }
            break;
        }
    }
    off.finish(
        job,
        if failed == 0 {
            trf("« {} » est disponible hors ligne.", &[&list.name])
        } else {
            trf("« {} » : {} titres non téléchargés.", &[&list.name, &failed.to_string()])
        },
    );
}

/// Nom affiché d'une liste gardée
pub fn label(key: &str, name: &str) -> String {
    if key == LIKED { tr("Titres likés").to_string() } else { name.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str) -> Track {
        Track { id: id.into(), title: id.into(), artist: String::new(), duration: None }
    }

    #[test]
    fn garde_annule_supprime() {
        let base = std::env::temp_dir().join(format!("encoretube-offline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let audio = base.join("src.m4a");
        std::fs::write(&audio, b"son").unwrap();
        std::fs::write(audio.with_extension("json"), "{}").unwrap();

        let off = Offline::new(&base);
        assert!(off.enqueue("a", "A", vec![t("un"), t("deux")]));
        assert!(!off.enqueue("b", "B", vec![t("un")])); // un seul fil
        let (job, _) = off.next_list().unwrap();
        off.keep(job, "un", &audio).unwrap();
        off.keep(job, "deux", &audio).unwrap();
        assert_eq!(off.status("a", &[]), Status::Running { done: 2, total: 2 });
        assert_eq!(off.status("b", &[]), Status::Queued);
        // Annulé : ce qui arrive après n'est plus gardé
        off.cancel("a");
        off.keep(job, "trois", &audio).unwrap();
        assert!(off.path("trois").is_none());
        assert_eq!(off.status("a", &[t("un"), t("neuf")]), Status::Saved { missing: 1 });

        // Relu depuis le disque ; le titre commun survit à la suppression de « a »
        let off = Offline::new(&base);
        assert_eq!(off.tracks("a").len(), 2);
        off.delete("a");
        assert!(off.path("un").is_some() && off.path("deux").is_none());
        assert_eq!(off.status("a", &[]), Status::None);
        off.delete("b");
        assert!(off.path("un").is_none());
        // Les fichiers partent dans un fil à part
        assert!(gone(&base.join("offline/un.m4a")) && gone(&base.join("offline/deux.m4a")));
        assert!(base.join("offline/index.json").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Attend (5 s au plus) que le fichier ait disparu
    fn gone(p: &Path) -> bool {
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while p.exists() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        !p.exists()
    }

    /// Liste supprimée pendant la copie d'un de ses titres : `delete` rend la main tout de
    /// suite, le titre ne réapparaît pas et aucun fichier ne reste
    #[test]
    fn supprime_pendant_la_copie() {
        let base = std::env::temp_dir().join(format!("encoretube-offline-copie-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let audio = base.join("src.m4a");
        std::fs::write(&audio, b"son").unwrap();
        std::fs::write(audio.with_extension("json"), "{}").unwrap();

        let off = Offline::new(&base);
        off.enqueue("a", "A", vec![t("un")]);
        let (job, _) = off.next_list().unwrap();
        let dir = base.join("offline");
        std::thread::scope(|sc| {
            // Disque « occupé » : la mise en place du titre attend, la copie est déjà faite
            let busy = lock(&off.io);
            let copy = sc.spawn(|| off.keep(job, "un", &audio));
            let until = std::time::Instant::now() + Duration::from_secs(5);
            while !dir.join("un.part").exists() && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(dir.join("un.part").exists(), "copie non commencée");
            let before = std::time::Instant::now();
            off.delete("a");
            assert!(before.elapsed() < Duration::from_millis(200), "delete a attendu le disque");
            assert_eq!(off.status("a", &[]), Status::None);
            drop(busy);
            copy.join().unwrap().unwrap();
        });
        assert!(off.path("un").is_none(), "titre réapparu");
        for ext in ["m4a", "json", "part"] {
            assert!(gone(&dir.join(format!("un.{ext}"))), "fichier orphelin un.{ext}");
        }
        // Redemandée puis supprimée : l'index suit
        off.enqueue("a", "A", vec![t("un")]);
        let (job, _) = off.next_list().unwrap();
        off.keep(job, "un", &audio).unwrap();
        assert!(off.path("un").is_some() && dir.join("un.m4a").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
