//! Cache audio persistant : les titres écoutés restent sur disque (jusqu'à la taille choisie)
//! et se relancent sans téléchargement. Les moins récemment écoutés partent en premier.

use crate::analysis::Analysis;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

fn sidecar(audio: &Path) -> PathBuf {
    audio.with_extension("json")
}

/// Analyse déjà calculée pour ce fichier (évite de relire tout le titre)
pub fn load_analysis(audio: &Path) -> Option<Analysis> {
    serde_json::from_str::<Analysis>(&std::fs::read_to_string(sidecar(audio)).ok()?).ok().map(Analysis::sane)
}

/// Une seule analyse à la fois : le processeur reste disponible, et le lecteur et le
/// téléchargement hors ligne n'analysent jamais le même titre en même temps
pub fn analysis_turn() -> std::sync::MutexGuard<'static, ()> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Analyse du titre : relue si elle existe déjà, sinon calculée et enregistrée
pub fn analysis_of(audio: &Path) -> Analysis {
    load_analysis(audio).unwrap_or_else(|| {
        let _one = analysis_turn();
        // Un autre fil a pu la faire pendant l'attente
        load_analysis(audio).unwrap_or_else(|| {
            let a = crate::analysis::analyze(audio);
            save_analysis(audio, &a);
            a
        })
    })
}

pub fn save_analysis(audio: &Path, a: &Analysis) {
    if let Ok(s) = serde_json::to_string(a) {
        let _ = std::fs::write(sidecar(audio), s);
    }
}

/// Marque le titre comme écouté à l'instant (il passe en dernier dans la file de suppression)
pub fn touch(audio: &Path) {
    if let Ok(f) = std::fs::File::options().write(true).open(audio) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// Supprime les titres les plus anciens jusqu'à repasser sous `cap` octets.
/// Les titres de `keep` (en cours, préchargés) ne sont jamais supprimés.
pub fn trim(dir: &Path, cap: u64, keep: &HashSet<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let m = e.metadata().ok()?;
            (m.is_file() && p.extension().is_some_and(|x| x != "json")).then(|| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len(), p))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= cap {
        return;
    }
    files.sort_by_key(|f| f.0);
    for (_, len, p) in files {
        if total <= cap {
            break;
        }
        let id = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        if keep.contains(id) {
            continue;
        }
        if std::fs::remove_file(&p).is_ok() {
            let _ = std::fs::remove_file(sidecar(&p));
            total = total.saturating_sub(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn supprime_les_plus_anciens() {
        let dir = std::env::temp_dir().join("ytm-cache-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (i, id) in ["aaa", "bbb", "ccc", "ddd"].iter().enumerate() {
            let p = dir.join(format!("{id}.m4a"));
            std::fs::write(&p, vec![0u8; 1000]).unwrap();
            std::fs::write(p.with_extension("json"), "{}").unwrap();
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000 + i as u64)).unwrap();
        }
        let keep: HashSet<String> = ["aaa".to_string()].into();
        trim(&dir, 3000, &keep);
        let left: HashSet<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        // aaa est protégé, bbb (le plus ancien restant) part, ccc et ddd restent
        assert!(left.contains("aaa.m4a") && !left.contains("bbb.m4a") && !left.contains("bbb.json"));
        assert!(left.contains("ccc.m4a") && left.contains("ddd.m4a"));
    }
}
