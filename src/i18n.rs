//! Traduction de l'interface : le français est la langue source, l'anglais est servi
//! si Windows n'est pas en français (ou si l'utilisateur le choisit dans les Réglages).

use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

/// Applique le choix des Réglages (0 = auto)
pub fn apply(choice: u8) {
    set_english(match choice {
        1 => false,
        2 => true,
        _ => system_is_english(),
    });
}

pub fn set_english(on: bool) {
    ENGLISH.store(on, Ordering::Relaxed);
}

pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// Langue de Windows (ou de l'environnement) : vrai si ce n'est pas du français
pub fn system_is_english() -> bool {
    #[cfg(windows)]
    {
        // Identifiant de langue de l'interface Windows ; 0x0C = français
        let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        (id & 0x3FF) != 0x0C
    }
    #[cfg(not(windows))]
    {
        !std::env::var("LANG").unwrap_or_default().starts_with("fr")
    }
}

/// Texte traduit (renvoie le français tel quel si l'anglais n'est pas actif ou inconnu)
pub fn tr(fr: &'static str) -> &'static str {
    if !english() {
        return fr;
    }
    en(fr).unwrap_or(fr)
}

/// Texte traduit avec des `{}` remplacés dans l'ordre
pub fn trf(fr: &'static str, args: &[&str]) -> String {
    let mut out = tr(fr).to_string();
    for a in args {
        if let Some(i) = out.find("{}") {
            out.replace_range(i..i + 2, a);
        }
    }
    out
}

fn en(fr: &str) -> Option<&'static str> {
    Some(match fr {
        // Navigation
        "Accueil" => "Home",
        "Lancer une radio" => "Start radio",
        "Minuteur de mise en veille" => "Sleep timer",
        "Arrêter la musique…" => "Stop the music…",
        "Dans 15 min" => "In 15 min",
        "Dans 30 min" => "In 30 min",
        "Dans 1 h" => "In 1 h",
        "À la fin du titre" => "At the end of the song",
        "Désactiver le minuteur" => "Turn off timer",
        "fin du titre" => "end of song",
        "Automix" => "Automix",
        "Cale le tempo et les temps du titre suivant sur le titre en cours, comme un DJ (tempos à moins de 6 % d'écart)." => "Matches the next song's tempo and beats to the current one, like a DJ (tempos within 6%).",
        "Style de transition" => "Transition style",
        "Fondu : classique. Mélange : les basses s'échangent au milieu. Montée : le titre suivant s'ouvre peu à peu." => "Fade: classic. Blend: basslines swap halfway. Rise: the next song opens up gradually.",
        "Fondu" => "Fade",
        "Mélange" => "Blend",
        "Montée" => "Rise",
        "Aléatoire intelligent" => "Smart shuffle",
        "En aléatoire, enchaîne de préférence des titres au tempo proche parmi ceux déjà prêts." => "In shuffle, prefers songs with a close tempo among those already prepared.",
        "La croix" => "Close button",
        "Quitter arrête tout. Zone de notification : la musique continue, l'icône reste près de l'horloge." => "Quit stops everything. Notification area: music keeps playing, the icon stays next to the clock.",
        "Zone de notification" => "Notification area",
        "Le bouton réduire" => "Minimize button",
        "Barre des tâches : comme une appli normale. Zone de notification : disparaît de la barre des tâches." => "Taskbar: like a normal app. Notification area: hides from the taskbar.",
        "Barre des tâches" => "Taskbar",
        "Lecture immédiate" => "Instant playback",
        "Lance un titre pendant son téléchargement, sans attendre qu'il soit complet." => "Starts a song while it downloads, without waiting for it to finish.",
        "Précharger 3 titres d'avance" => "Preload 3 songs ahead",
        "Skip instantané. Désactivé : seul le titre suivant est préparé, juste avant la fin." => "Instant skips. Off: only the next song is prepared, just before the end.",
        "Nouvelle playlist" => "New playlist",
        "Nouvelle playlist…" => "New playlist…",
        "Créer" => "Create",
        "Par URL" => "By URL",
        "Nom de la playlist" => "Playlist name",
        "Avec « {} ». Elle sera privée sur ton compte YouTube." => "With \"{}\". It will be private on your YouTube account.",
        "Playlist « {} » créée avec « {} »." => "Playlist \"{}\" created with \"{}\".",
        "Playlist « {} » créée." => "Playlist \"{}\" created.",
        "Création impossible : {}" => "Couldn't create: {}",
        "Connecte ton compte pour créer une playlist." => "Sign in to create a playlist.",
        "Notification de titre" => "Song notification",
        "Affiche le titre suivant dans une notification Windows quand l'appli est en arrière-plan." => "Shows the next song in a Windows notification when the app is in the background.",
        "Ouvrir EncoreTube" => "Open EncoreTube",
        "Paroles" => "Lyrics",
        "Paroles indisponibles pour le moment." => "Lyrics unavailable right now.",
        "Pas de paroles pour ce titre." => "No lyrics for this song.",
        "Mini-lecteur (M)" => "Mini player (M)",
        "Lire ensuite" => "Play next",
        "Voir l'artiste" => "Go to artist",
        "Artiste introuvable." => "Artist not found.",
        "Répéter le titre" => "Repeat song",
        "Titre" => "Song",
        "Préchargés : {}/{}" => "Preloaded: {}/{}",
        "Bonjour" => "Good morning",
        "Bon après-midi" => "Good afternoon",
        "Bonsoir" => "Good evening",
        "Bonne nuit" => "Good night",
        "EN COURS" => "NOW PLAYING",
        "EN PAUSE" => "PAUSED",
        "Écoutés récemment" => "Recently played",
        "Tes 50 derniers titres" => "Your last 50 songs",
        "Cache audio" => "Audio cache",
        "Garde les titres écoutés sur ton disque : ils se relancent sans attente, même après un redémarrage. Les plus anciens partent en premier." => "Keeps played songs on your disk: they start instantly, even after a restart. The oldest go first.",
        "Non" => "Off",
        "Vider" => "Clear",
        "Cache audio vidé." => "Audio cache cleared.",
        "EncoreTube s'est fermé suite à une erreur" => "EncoreTube closed because of an error",
        "Tu peux envoyer un rapport anonyme pour aider à corriger le problème. Il contient la version, le système et le message d'erreur : ni nom, ni compte, ni cookies." => "You can send an anonymous report to help fix the problem. It contains the version, the system and the error message: no name, no account, no cookies.",
        "Voir le rapport" => "Show report",
        "Masquer le rapport" => "Hide report",
        "Toujours envoyer sans demander" => "Always send without asking",
        "Envoyer le rapport" => "Send report",
        "Ne pas envoyer" => "Don't send",
        "Rapport envoyé, merci !" => "Report sent, thank you!",
        "Rapports de plantage" => "Crash reports",
        "Rapport anonyme envoyé au développeur si l'appli plante." => "Anonymous report sent to the developer if the app crashes.",
        "Demander" => "Ask",
        "Toujours" => "Always",
        "Jamais" => "Never",
        "Historique" => "History",
        "Filtrer…" => "Filter…",
        "Titres likés" => "Liked songs",
        "Playlists" => "Playlists",
        "Réglages" => "Settings",
        "Rechercher…" => "Search…",
        "Compte connecté" => "Account connected",
        "Se connecter" => "Sign in",
        "Connexion…" => "Signing in…",
        "Ajouter une playlist par URL" => "Add a playlist by URL",
        "Importer mes playlists YouTube Music" => "Import my YouTube Music playlists",
        "Importe tes playlists avec ⬇ ou ajoute une URL avec +." => "Import your playlists with ⬇ or add a URL with +.",
        "URL de la playlist" => "Playlist URL",
        "Nom" => "Name",
        "Ajouter" => "Add",
        "Annuler" => "Cancel",
        "Retirer de la liste" => "Remove from list",
        "Version {} disponible" => "Version {} available",
        "Cliquer pour mettre à jour" => "Click to update",
        "Installation…" => "Installing…",
        // Accueil
        "Que veux-tu écouter ?" => "What do you want to listen to?",
        "Toute ta bibliothèque" => "Your whole library",
        "Reprendre" => "Resume",
        "Rechercher" => "Search",
        "Titres, artistes, albums" => "Songs, artists, albums",
        "Tes playlists" => "Your playlists",
        "Raccourcis" => "Shortcuts",
        "Rechercher, ouvrir, lancer une action" => "Search, open, run an action",
        "Lecture / pause" => "Play / pause",
        "Titre suivant" => "Next track",
        "Titre précédent" => "Previous track",
        "Volume" => "Volume",
        "Espace" => "Space",
        // Liste
        "{} titres" => "{} songs",
        "Tout lire" => "Play all",
        "Aléatoire" => "Shuffle",
        "TITRE" => "TITLE",
        "DURÉE" => "TIME",
        "Chargement…" => "Loading…",
        "Rien à afficher ici." => "Nothing to show here.",
        "Retirer des titres likés" => "Remove from liked songs",
        "J'aime" => "Like",
        "Ajouter à la file" => "Add to queue",
        "Titres" => "Songs",
        "Vidéos" => "Videos",
        "Albums" => "Albums",
        "Artistes" => "Artists",
        // File d'attente / lecteur
        "À suivre" => "Up next",
        "Masquer la file" => "Hide queue",
        "La file est vide." => "The queue is empty.",
        "Retirer de la file" => "Remove from queue",
        "Rien en lecture" => "Nothing playing",
        "Ajouter à une playlist" => "Add to a playlist",
        "Ajouter à…" => "Add to…",
        "Aucune playlist enregistrée" => "No saved playlist",
        "File d'attente" => "Queue",
        "Fin : radio" => "End: radio",
        "Fin : boucle" => "End: loop",
        "Fin : arrêt" => "End: stop",
        // Réglages
        "Lecture" => "Playback",
        "Fondu enchaîné" => "Crossfade",
        "Durée du chevauchement entre deux titres." => "Overlap between two songs.",
        "désactivé" => "off",
        "À la fin de la file" => "When the queue ends",
        "Radio : titres du même style choisis par YouTube." => "Radio: similar songs picked by YouTube.",
        "Radio" => "Radio",
        "Boucle" => "Loop",
        "Arrêt" => "Stop",
        "Fondu intelligent" => "Smart crossfade",
        "Coupe les silences de début et de fin pour enchaîner sans trou." => "Trims leading and trailing silence for gapless transitions.",
        "Volume égalisé" => "Volume leveling",
        "Même niveau sonore d'un titre à l'autre." => "Same loudness from one song to the next.",
        "Volume progressif" => "Fine volume",
        "Plus de finesse à bas volume." => "More precision at low volume.",
        "Reprendre au lancement" => "Resume on startup",
        "Retrouver la file et la position, en pause." => "Restore the queue and position, paused.",
        "Compte YouTube" => "YouTube account",
        "Connecté" => "Connected",
        "Non connecté" => "Not connected",
        "Bibliothèque, likes, playlists et audio Premium actifs." => "Library, likes, playlists and Premium audio enabled.",
        "Sans compte : recherche et écoute uniquement." => "Without an account: search and listening only.",
        "Reconnecter" => "Reconnect",
        "Se connecter avec Google" => "Sign in with Google",
        "Extension Chrome / Edge" => "Chrome / Edge extension",
        "Alternative si Google refuse la fenêtre de connexion." => "Alternative if Google blocks the sign-in window.",
        "Ouvrir le dossier" => "Open folder",
        "Démarrage et fenêtre" => "Startup and window",
        "Lancer avec Windows" => "Start with Windows",
        "Démarrer caché" => "Start hidden",
        "Au lancement avec Windows, rester dans la zone de notification." => "When starting with Windows, stay in the notification area.",
        "Fermer = réduire" => "Close = minimize",
        "Fermer la fenêtre laisse la musique tourner." => "Closing the window keeps the music playing.",
        "Couleurs" => "Colors",
        "Pochette : aux couleurs du titre en cours. Aurore : celles de l'icône." => "Artwork: colors of the current song. Aurora: the icon's colors.",
        "Pochette" => "Artwork",
        "Aurore" => "Aurora",
        "Sobre" => "Plain",
        "Langue" => "Language",
        "Langue de l'interface." => "Interface language.",
        "Auto" => "Auto",
        "Intégrations" => "Integrations",
        "Discord" => "Discord",
        "Affiche « Écoute YouTube Music » avec le titre, l'artiste et la pochette." => "Shows \"Listening to YouTube Music\" with the song, artist and artwork.",
        "ID d'application personnalisé" => "Custom application ID",
        "Facultatif : laisse vide pour utiliser celui de EncoreTube." => "Optional: leave empty to use EncoreTube's.",
        "Par défaut" => "Default",
        "À propos" => "About",
        "yt-dlp {} · mis à jour automatiquement chaque jour" => "yt-dlp {} · updated automatically every day",
        "Mettre à jour yt-dlp" => "Update yt-dlp",
        "Mises à jour" => "Updates",
        "EncoreTube vérifie chaque jour s'il existe une nouvelle version." => "EncoreTube checks for a new version every day.",
        "Mettre à jour" => "Update",
        "Dossier de l'appli" => "App folder",
        "Réglages, journal, outils." => "Settings, log, tools.",
        "Ouvrir" => "Open",
        "Client non officiel, sans lien avec YouTube ni Google. Licence MIT. Police Inter (SIL OFL)." => "Unofficial client, not affiliated with YouTube or Google. MIT license. Inter font (SIL OFL).",
        "Code source" => "Source code",
        // Palette
        "Rechercher un titre, une playlist ou une action…" => "Search for a song, a playlist or an action…",
        "Recherche" => "Search",
        "Rechercher « {} »" => "Search \"{}\"",
        "Actions" => "Actions",
        "Titres " => "Songs",
        "Lire" => "Play",
        "Pause" => "Pause",
        "Afficher la file d'attente" => "Show queue",
        "Masquer la file d'attente" => "Hide queue",
        "Importer mes playlists" => "Import my playlists",
        "Reconnecter le compte" => "Reconnect account",
        "Playlist" => "Playlist",
        "Aucun résultat" => "No results",
        "Fermer" => "Close",
        "Échap" => "Esc",
        // Accueil / bienvenue
        "Bienvenue dans EncoreTube" => "Welcome to EncoreTube",
        "Un lecteur YouTube Music léger, avec fondu enchaîné." => "A lightweight YouTube Music player, with crossfade.",
        "Lecteur prêt" => "Player ready",
        "Connecte ton compte" => "Connect your account",
        "La fenêtre de connexion Google est ouverte : connecte-toi, elle se fermera toute seule." => "The Google sign-in window is open: sign in, it will close by itself.",
        "Pour retrouver ta bibliothèque, tes likes et l'audio Premium. Une fenêtre Google s'ouvre, puis se ferme toute seule." => "To get your library, likes and Premium audio. A Google window opens, then closes by itself.",
        "Connexion en cours…" => "Signing in…",
        "Plus tard" => "Later",
        "Masquer les autres méthodes" => "Hide other methods",
        "Autres méthodes de connexion" => "Other sign-in methods",
        "Ouvre chrome://extensions (ou edge://extensions) et active le Mode développeur." => "Open chrome://extensions (or edge://extensions) and turn on Developer mode.",
        "« Charger l'extension non empaquetée » → choisis le dossier extension-chrome." => "\"Load unpacked\" → pick the extension-chrome folder.",
        "Connecte-toi sur music.youtube.com dans ce navigateur : c'est tout." => "Sign in to music.youtube.com in that browser: that's it.",
        "Ouvrir le dossier de l'extension" => "Open the extension folder",
        "Fichier cookies.txt" => "cookies.txt file",
        "En navigation privée, connecte-toi sur music.youtube.com." => "In a private window, sign in to music.youtube.com.",
        "Exporte les cookies avec « Get cookies.txt LOCALLY » sous le nom cookies.txt dans le dossier de l'appli." => "Export cookies with \"Get cookies.txt LOCALLY\" as cookies.txt in the app folder.",
        "Ferme la fenêtre privée sans te déconnecter, puis clique sur Vérifier." => "Close the private window without signing out, then click Check.",
        "Vérifier" => "Check",
        "Sans compte, la recherche et l'écoute fonctionnent quand même." => "Without an account, search and listening still work.",
        "Ta musique, en toute légèreté" => "Your music, light as a feather",
        // Messages
        "Compte connecté. Bonne écoute !" => "Account connected. Enjoy!",
        "Connexion non terminée. Si Google refuse la fenêtre intégrée, utilise la méthode manuelle (cookies.txt)." => "Sign-in not completed. If Google blocks the window, use another sign-in method.",
        "Impossible d'ouvrir la fenêtre de connexion." => "Couldn't open the sign-in window.",
        "Import impossible ({}). Ajoute tes playlists par URL." => "Import failed ({}). Add your playlists by URL.",
        "Connecte ton compte pour importer tes playlists." => "Sign in to import your playlists.",
        "Se déconnecter" => "Sign out",
        "Compte déconnecté." => "Signed out.",
        "Playlist introuvable : si elle est privée, connecte ton compte pour l'ouvrir." => "Playlist not found: if it is private, sign in to open it.",
        "Playlist introuvable : elle a peut-être été supprimée ou rendue privée par son auteur ({})." => "Playlist not found: its owner may have deleted it or made it private ({}).",
        "ta connexion Google a expiré, reconnecte ton compte" => "your Google session has expired, sign in again",
        "{} playlist(s) importée(s)." => "{} playlist(s) imported.",
        "« {} » ajouté à « {} »." => "\"{}\" added to \"{}\".",
        "URL de « {} » sans identifiant de playlist." => "\"{}\" URL has no playlist ID.",
        "EncoreTube {} est disponible." => "EncoreTube {} is available.",
        "EncoreTube est à jour." => "EncoreTube is up to date.",
        "Vérification impossible : {}" => "Couldn't check: {}",
        "Mise à jour impossible : {}" => "Update failed: {}",
        "Mise à jour de yt-dlp lancée…" => "Updating yt-dlp…",
        "Démarrage auto impossible : {}" => "Couldn't set startup: {}",
        "cookies.txt introuvable dans le dossier de l'appli." => "cookies.txt not found in the app folder.",
        "Préparation de yt-dlp…" => "Preparing yt-dlp…",
        "Téléchargement de yt-dlp…" => "Downloading yt-dlp…",
        "Téléchargement de Deno (moteur JavaScript pour yt-dlp)…" => "Downloading Deno (JavaScript engine for yt-dlp)…",
        "Deno n'a pas pu être téléchargé : certains titres risquent d'échouer." => "Deno couldn't be downloaded: some songs may fail.",
        "« {} » est indisponible sur YouTube, titre ignoré." => "\"{}\" is unavailable on YouTube, skipped.",
        "Échec du téléchargement de « {} » : {}" => "Couldn't download \"{}\": {}",
        "Lecture impossible : {}" => "Can't play: {}",
        "Radio indisponible : {}" => "Radio unavailable: {}",
        "Pas de sortie audio : {}" => "No audio output: {}",
        "YouTube demande une pause : nouvel essai dans {} min." => "YouTube asked for a pause: retrying in {} min.",
        "Préparation de yt-dlp en cours, réessaie dans un instant." => "Preparing yt-dlp, try again in a moment.",
        "{} · en pause" => "{} · paused",
        "Écouter sur YouTube Music" => "Listen on YouTube Music",
        // Zone de notification
        "Afficher" => "Show",
        "Lecture / Pause" => "Play / Pause",
        "Suivant" => "Next",
        "Quitter" => "Quit",
        _ => return None,
    })
}
