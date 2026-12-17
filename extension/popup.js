const el = document.getElementById("status");
const MESSAGES = {
  notLoggedIn: ['Connecte-toi d\'abord sur <a href="https://music.youtube.com" target="_blank">music.youtube.com</a>, puis reviens ici.', "warn"],
  appClosed: ["EncoreTube n'est pas ouvert. Lance l'appli, puis clique sur « Envoyer à EncoreTube ».", "warn"],
  refused: ["EncoreTube a refusé la session. Mets l'appli à jour.", "warn"],
};

function show(state) {
  if (!state) return;
  if (state.ok) {
    el.textContent = "✓ EncoreTube est connecté à ton compte. Ça reste à jour tout seul.";
    el.className = "ok";
  } else {
    const [html, cls] = MESSAGES[state.reason] || ["Erreur inconnue.", "warn"];
    el.innerHTML = html;
    el.className = cls;
  }
}

document.getElementById("send").addEventListener("click", () => {
  el.textContent = "Envoi…";
  el.className = "";
  chrome.runtime.sendMessage("sync", show);
});
chrome.runtime.sendMessage("sync", show);
