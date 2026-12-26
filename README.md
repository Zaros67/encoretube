<p align="center">
  <img src="assets/icon256.png" width="112" alt="Icône EncoreTube">
</p>

<h1 align="center">EncoreTube</h1>

<p align="center">
  <b>Un lecteur YouTube Music léger pour Windows, avec un vrai fondu enchaîné.</b><br>
  Natif en Rust : pas d'Electron, pas de navigateur embarqué, environ 90 Mo de RAM.
</p>

<p align="center">
  <img alt="Windows 10/11" src="https://img.shields.io/badge/Windows-10%20%2F%2011-0078D4?style=flat-square">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-egui%20%2B%20rodio-B7410E?style=flat-square">
  <img alt="Licence MIT" src="https://img.shields.io/badge/licence-MIT-8B7CF6?style=flat-square">
  <img alt="Langues" src="https://img.shields.io/badge/interface-FR%20%7C%20EN-F25C9A?style=flat-square">
</p>

<p align="center">
  <img src="docs/home.png" width="860" alt="Écran d'accueil de EncoreTube">
</p>

<p align="center"><a href="#english">English below</a></p>

---

## Pourquoi

Presque tous les clients YouTube Music pour PC embarquent un navigateur complet : plusieurs processus et 500 Mo de RAM pour écouter de la musique, et toujours pas de fondu enchaîné. EncoreTube garde l'essentiel, ajoute ce qui manque, et tourne en tâche de fond sans qu'on y pense.

| | Client Electron classique | EncoreTube |
|---|---|---|
| Mémoire | ~500 Mo, plusieurs processus | **~90 Mo**, un processus |
| Fondu enchaîné | non | **oui, réglable 0 à 12 s, intelligent** |
| Automix (temps calés comme un DJ) | non | **oui, sur toutes tes playlists** |
| Volume égalisé entre les titres | non | **oui** |
| Skip | attente à chaque titre | **3 titres préchargés, lecture immédiate** |

## Ce qu'il sait faire

**Lecture**
- **Automix** : le tempo et les temps du titre suivant sont calés sur le titre en cours, la transition dure un nombre entier de mesures, et la vitesse revient doucement à la normale ensuite
- **Styles de transition** : *Fondu*, *Mélange* (les basses s'échangent au milieu) ou *Montée* (le titre suivant s'ouvre peu à peu)
- **Aléatoire intelligent** : en aléatoire, les titres au tempo proche s'enchaînent de préférence
- **Fondu enchaîné** réglable, **fondu intelligent** qui coupe les silences de début et de fin, **volume égalisé** d'un titre à l'autre
- **Lecture immédiate** : un titre démarre pendant son téléchargement, et les **3 suivants sont préchargés** pour des skips instantanés
- **Écoute hors ligne** : une playlist ou tes titres likés gardés sur le PC, à écouter dans l'appli sans connexion
- **Cache audio** optionnel (200 Mo à 1 Go) : tes titres préférés se relancent sans téléchargement
- Fin de file au choix : **radio**, **boucle**, **arrêt** ou **répéter le titre**
- **Radio** à partir de n'importe quel titre, **minuteur de mise en veille** (15 min, 30 min, 1 h ou fin du titre, avec un fondu de sortie)
- Titres bloqués dans ton pays remplacés automatiquement par la même version du même artiste, et ce choix est retenu

**Bibliothèque**
- Connexion Google intégrée : **titres likés**, **playlists**, audio **AAC 256 kbit/s** avec Premium
- **❤ J'aime**, **ajout à une playlist**, **création de playlist** sur ton compte
- **Recherche par onglets** (titres, vidéos, albums, artistes, playlists), **pages artiste**, **paroles**
- **Historique** des 50 derniers titres, **filtre** dans les longues listes, file d'attente **réorganisable**

**Windows**
- **Touches multimédia** et panneau média de Windows avec la pochette
- **Mini-lecteur** toujours au premier plan, **zone de notification**, **progression dans la barre des tâches**
- Démarrage avec Windows, **reprise** de la file et de la position, **sortie audio** qui suit celle de Windows
- **Discord** : « Écoute YouTube Music » avec titre, artiste et pochette, sans rien configurer
- Mises à jour automatiques, interface **français / anglais**

<table>
  <tr>
    <td><img src="docs/list.png" alt="Playlist"></td>
    <td><img src="docs/lyrics.png" alt="Paroles"></td>
  </tr>
  <tr>
    <td align="center"><sub>Playlist avec la file d'attente et le voyant de préchargement</sub></td>
    <td align="center"><sub>Paroles du titre en cours</sub></td>
  </tr>
  <tr>
    <td><img src="docs/palette.png" alt="Palette de commandes"></td>
    <td><img src="docs/settings.png" alt="Réglages"></td>
  </tr>
  <tr>
    <td align="center"><sub>Palette de commandes (Ctrl+K)</sub></td>
    <td align="center"><sub>Réglages</sub></td>
  </tr>
</table>

<p align="center">
  <img src="docs/mini.png" width="380" alt="Mini-lecteur"><br>
  <sub>Le mini-lecteur, toujours au premier plan</sub>
</p>

## Installation

**Avec l'installateur (recommandé)** : télécharge `EncoreTube-Setup-x64.exe` dans les [Releases](../../releases) et lance-le. Pas besoin de droits administrateur : EncoreTube s'installe dans ton profil (`%LOCALAPPDATA%\Programs\EncoreTube`), avec un raccourci dans le menu Démarrer (et sur le bureau si tu le coches). Il se désinstalle depuis *Paramètres → Applications*, qui te demande s'il faut aussi effacer tes réglages et ta connexion.

**Version portable** : télécharge `EncoreTube-windows-x64.zip`, dézippe le dossier où tu veux (pas dans *Program Files*) et lance `encoretube.exe`. Tout reste dans son dossier.

Si Windows affiche « Windows a protégé votre ordinateur » : *Informations complémentaires* → *Exécuter quand même* (l'appli n'est pas signée par un éditeur payant).

Au premier lancement, l'appli télécharge seule ce dont elle a besoin dans son sous-dossier `tools\` : [yt-dlp](https://github.com/yt-dlp/yt-dlp) et [Deno](https://deno.com) (le moteur JavaScript dont yt-dlp a besoin). yt-dlp est ensuite mis à jour automatiquement chaque jour, et l'appli elle-même vérifie chaque jour s'il existe une nouvelle version.

## Connecter ton compte

Sans compte, la recherche et l'écoute fonctionnent. Pour ta bibliothèque, tes likes, tes playlists et l'audio Premium, la fenêtre **Se connecter avec Google** s'ouvre toute seule au premier lancement. Une fois connecté, elle se ferme et c'est fini.

<details>
<summary>Si Google refuse la fenêtre de connexion</summary>

**Extension Chrome / Edge « EncoreTube Connect »** (session toujours à jour) :

1. Réglages → **Extension Chrome / Edge** → *Ouvrir le dossier*.
2. Dans `chrome://extensions` (ou `edge://extensions`), active le **Mode développeur**, puis **Charger l'extension non empaquetée** et choisis ce dossier.
3. Connecte-toi sur music.youtube.com dans ce navigateur. L'extension transmet ta session à EncoreTube **uniquement sur ce PC** (127.0.0.1), et à nouveau à chaque renouvellement par Google.

**Méthode manuelle** :

1. Installe l'extension **Get cookies.txt LOCALLY** et autorise-la en navigation privée.
2. Dans une **fenêtre privée**, connecte-toi sur https://music.youtube.com.
3. Exporte les cookies sous le nom `cookies.txt` **dans le dossier de l'appli**.
4. **Ferme la fenêtre privée sans te déconnecter**.

</details>

> `cookies.txt` et le dossier `webview\` donnent accès à ton compte Google : ne les partage jamais.

## Raccourcis

| Touche | Action |
|---|---|
| `Espace` | Lecture / pause |
| `←` / `→` | Reculer / avancer de 5 s |
| `Ctrl` + `←` / `→` | Titre précédent / suivant |
| `Ctrl` + `↑` / `↓` | Volume (ou la molette sur la barre de volume) |
| `L` | J'aime le titre en cours |
| `M` | Mini-lecteur |
| `Ctrl` + `K` | Palette de commandes : rechercher, ouvrir, lancer une action |

Clic droit sur un titre : *Lire ensuite*, *Ajouter à la file*, *Lancer une radio*, *Ajouter à une playlist*, *Voir l'artiste*. Les titres de la file se déplacent au glisser-déposer.

## Ménager YouTube

L'appli sollicite YouTube au rythme d'une écoute normale : un téléchargement à la fois, la recherche et la radio sans ton compte. Si YouTube répond « trop de requêtes », elle **se met en pause toute seule** (2 min, plus longtemps si ça se répète), garde ta file et reprend. Le préchargement de 3 titres peut être désactivé dans les Réglages.

<details>
<summary>Fichiers à côté de l'appli</summary>

| Fichier | Rôle |
|---|---|
| `config.json` | Réglages |
| `cookies.txt`, `webview\` | Ta session YouTube Music |
| `state.json`, `history.json` | File, position, historique |
| `blocked.json` | Versions de remplacement des titres bloqués |
| `cache\` | Audio (temporaire, ou cache persistant si activé) |
| `offline\` | Titres gardés pour l'écoute hors ligne |
| `tools\` | yt-dlp et Deno |
| `extension-chrome\` | Extension « EncoreTube Connect » |
| `encoretube.log` | Journal |

</details>

<details>
<summary>Dépannage</summary>

- **« YouTube demande une pause »** : l'appli lève le pied toute seule, la lecture reprend après le délai affiché.
- **Plus rien ne se charge, erreur 403** : Réglages → À propos → **Mettre à jour yt-dlp**.
- **Les titres likés ne se chargent plus** : Réglages → **Reconnecter**.
- **Un titre est « indisponible »** : il est bloqué ou supprimé et aucune autre version n'a été trouvée.
- Le détail des erreurs est dans `encoretube.log`.

</details>

## Compiler soi-même

Prérequis : [Rust](https://rustup.rs) et les outils de compilation C++ de Visual Studio (Build Tools). Sous Windows, `installer-et-compiler.bat` vérifie et installe tout, puis compile.

```powershell
git clone https://github.com/Zaros67/encoretube
cd encoretube
cargo build --release
```

L'exécutable est dans `target\release\encoretube.exe`. Pour tester l'interface sans réseau : `YTM_DEMO=1`.

Publier une version : pousser un tag `vX.Y.Z`. GitHub Actions compile l'exe et attache `EncoreTube-windows-x64.zip` et l'installateur `EncoreTube-Setup-x64.exe` (Inno Setup, `installer/encoretube.iss`) à la release, et les applis installées le proposent en mise à jour.

**Briques utilisées** : [egui](https://github.com/emilk/egui) (interface), [rodio](https://github.com/RustAudio/rodio) / [Symphonia](https://github.com/pdeljanov/Symphonia) (audio), [souvlaki](https://github.com/Sinono3/souvlaki) (contrôles média), [tray-icon](https://github.com/tauri-apps/tray-icon), [wry](https://github.com/tauri-apps/wry) (connexion Google), [discord-rich-presence](https://github.com/vionya/discord-rich-presence), [yt-dlp](https://github.com/yt-dlp/yt-dlp). Police [Inter](https://rsms.me/inter/) (SIL Open Font License).

## Avertissement

EncoreTube est un projet personnel **non officiel**, sans lien avec YouTube ni Google. Il s'appuie sur yt-dlp et sur l'API interne de YouTube Music, qui peuvent changer à tout moment. Les fichiers audio (cache et écoute hors ligne) ne servent qu'à la lecture dans l'appli : pas d'export. Utilise-le dans le respect des conditions d'utilisation de YouTube.

## Licence

[MIT](LICENSE) © Zaros

---

<a id="english"></a>

## English

**EncoreTube** is a lightweight, native YouTube Music player for Windows, written in Rust (egui + rodio): no Electron, no embedded browser, about 90 MB of RAM.

- **Automix**: beat-matched transitions (tempo and beats aligned, length in whole bars), with *Fade*, *Blend* (bass swap) or *Rise* styles, and **smart shuffle** that favours close tempos
- **Real crossfade** (0–12 s), smart crossfade that trims silences, **loudness leveling**
- **Instant playback** while downloading, **3 songs preloaded** for instant skips, optional **audio cache**, **offline playlists**
- Built-in Google sign-in: **liked songs, playlists, Premium 256 kbps AAC**, likes, add to / create playlists
- Tabbed search, **artist pages**, **lyrics**, history, list filter, drag-and-drop queue
- **Radio** from any song, **sleep timer**
- **Media keys** and Windows media overlay, **mini player**, tray, taskbar progress, start with Windows, resume
- **Discord Rich Presence** out of the box, auto-updates
- Interface in **English and French** (follows Windows, or pick it in Settings)

**Install**: download `EncoreTube-Setup-x64.exe` from [Releases](../../releases) and run it (no admin rights needed), or use the portable `EncoreTube-windows-x64.zip`: unzip, run `encoretube.exe`. It fetches yt-dlp and Deno by itself, and opens the Google sign-in window on first launch.

**Shortcuts**: `Space` play/pause · `←`/`→` seek 5 s · `Ctrl`+`←`/`→` previous/next · `Ctrl`+`↑`/`↓` volume · `L` like · `M` mini player · `Ctrl`+`K` command palette.

**Build**: `cargo build --release` (Rust + Visual Studio C++ Build Tools).

Unofficial personal project, not affiliated with YouTube or Google. MIT licensed.
