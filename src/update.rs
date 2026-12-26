//! Mise à jour de l'appli à partir des versions publiées sur GitHub.
//! Vérification une fois par jour ; l'installation remplace l'exe puis relance l'appli.

use serde_json::Value;
use std::io::Read;

/// Dépôt GitHub des versions publiées
pub const REPO: &str = "Zaros67/encoretube";
const ASSET: &str = "EncoreTube-windows-x64.zip";

#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
    /// Empreinte SHA-256 de l'archive annoncée par GitHub, si elle y est
    pub digest: Option<String>,
}

/// Compare deux versions « 1.2.3 » (le « v » initial est ignoré)
fn newer(remote: &str, local: &str) -> bool {
    let parse = |v: &str| -> Vec<u32> { v.trim_start_matches('v').split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    parse(remote) > parse(local)
}

/// Renvoie la nouvelle version si elle existe (None si à jour ou dépôt pas encore publié)
pub fn check(current: &str) -> Result<Option<UpdateInfo>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let mut resp = match crate::tools::http_api().get(&url).header("User-Agent", "encoretube").header("Accept", "application/vnd.github+json").call() {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(404)) => return Ok(None), // pas encore de version publiée
        Err(e) => return Err(e.to_string()),
    };
    let v: Value = serde_json::from_str(&resp.body_mut().read_to_string().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().unwrap_or_default();
    if tag.is_empty() || !newer(tag, current) {
        return Ok(None);
    }
    let asset = v["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["name"].as_str() == Some(ASSET)))
        .ok_or("archive de la version introuvable")?;
    let url = asset["browser_download_url"].as_str().ok_or("archive de la version introuvable")?;
    let digest = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).and_then(|d| crate::tools::find_digest(d, None));
    Ok(Some(UpdateInfo { version: tag.trim_start_matches('v').to_string(), url: url.to_string(), digest }))
}

/// Télécharge la nouvelle version et remplace l'exe. L'appel suivant à `relaunch` redémarre l'appli.
pub fn install(info: &UpdateInfo) -> Result<(), String> {
    let mut resp = crate::tools::http_download().get(&info.url).header("User-Agent", "encoretube").call().map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    resp.body_mut().with_config().limit(200 * 1024 * 1024).reader().read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    crate::tools::verify(&format!("EncoreTube {}", info.version), &bytes, info.digest.clone())?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let name = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().map(|f| f.name().to_string()))
        .find(|n| n.ends_with("encoretube.exe"))
        .ok_or("encoretube.exe absent de l'archive")?;
    let mut exe_bytes = Vec::new();
    zip.by_name(&name).map_err(|e| e.to_string())?.read_to_end(&mut exe_bytes).map_err(|e| e.to_string())?;
    if exe_bytes.len() < 1_000_000 {
        return Err("exe téléchargé invalide".into());
    }

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("dossier de l'appli introuvable")?;
    let new = dir.join("encoretube.new.exe");
    let old = dir.join("encoretube.old.exe");
    crate::tools::write_synced(&new, &exe_bytes).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&old);
    // Windows permet de renommer un exe en cours d'exécution (pas de l'écraser)
    std::fs::rename(&exe, &old).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe); // retour arrière
        return Err(e.to_string());
    }
    Ok(())
}

/// Lance la nouvelle version (elle attend que celle-ci soit fermée)
pub fn relaunch() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("--updated").spawn();
    }
}

/// Au démarrage : supprime l'ancienne version laissée par une mise à jour
pub fn cleanup() {
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
        let old = dir.join("encoretube.old.exe");
        for _ in 0..10 {
            if !old.exists() || std::fs::remove_file(&old).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions() {
        assert!(super::newer("v1.0.1", "1.0.0"));
        assert!(super::newer("1.10.0", "1.9.9"));
        assert!(!super::newer("v1.0.0", "1.0.0"));
        assert!(!super::newer("0.9.0", "1.0.0"));
    }
}
