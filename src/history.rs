//! Historique d'écoute : les 50 derniers titres, du plus récent au plus ancien.

use crate::ytdlp::Track;
use std::path::PathBuf;

const MAX: usize = 50;

fn path() -> PathBuf {
    crate::config::base_dir().join("history.json")
}

pub fn load() -> Vec<Track> {
    std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Ajoute un titre en tête (un titre déjà présent remonte au lieu d'être dupliqué)
pub fn add(track: &Track) {
    let mut list = load();
    if list.first().is_some_and(|t| t.id == track.id) {
        return;
    }
    list.retain(|t| t.id != track.id);
    list.insert(0, track.clone());
    list.truncate(MAX);
    if let Ok(s) = serde_json::to_string(&list) {
        crate::config::write_atomic(&path(), &s);
    }
}
