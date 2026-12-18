// EncoreTube Connect : envoie les cookies YouTube à EncoreTube, sur ce PC uniquement (127.0.0.1).
// Rien ne part sur Internet. Les cookies sont renvoyés dès que Google les renouvelle.

const APP = "http://127.0.0.1:47392/cookies";
let timer = null;

async function youtubeCookies() {
  const all = await chrome.cookies.getAll({ domain: "youtube.com" });
  return all.map((c) => ({
    domain: c.domain,
    path: c.path,
    secure: c.secure,
    httpOnly: c.httpOnly,
    expires: c.expirationDate ? Math.floor(c.expirationDate) : 0,
    name: c.name,
    value: c.value,
  }));
}

function loggedIn(cookies) {
  const names = new Set(cookies.map((c) => c.name));
  // Cookies principaux obligatoires : les seuls cookies « 3P » ne suffisent pas à YouTube
  return (names.has("SAPISID") || names.has("__Secure-1PAPISID")) && (names.has("SID") || names.has("__Secure-1PSID"));
}

// Renvoie { ok, reason } et mémorise le dernier état pour la fenêtre de l'extension
async function sync() {
  const cookies = await youtubeCookies();
  let state;
  if (!loggedIn(cookies)) {
    state = { ok: false, reason: "notLoggedIn" };
  } else {
    try {
      const r = await fetch(APP, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ cookies }) });
      state = r.ok ? { ok: true } : { ok: false, reason: "refused" };
    } catch (e) {
      state = { ok: false, reason: "appClosed" };
    }
  }
  state.at = Date.now();
  lastState = state;
  return state;
}

let lastState = null;

function schedule() {
  clearTimeout(timer);
  timer = setTimeout(sync, 3000); // regroupe les changements en rafale
}

chrome.cookies.onChanged.addListener((info) => {
  if (info.cookie.domain.endsWith("youtube.com")) schedule();
});
chrome.runtime.onInstalled.addListener(() => {
  chrome.alarms.create("ytm-sync", { periodInMinutes: 30 });
  sync();
});
chrome.runtime.onStartup.addListener(sync);
chrome.alarms.onAlarm.addListener((a) => a.name === "ytm-sync" && sync());

chrome.runtime.onMessage.addListener((msg, _sender, reply) => {
  if (msg === "sync") {
    sync().then(reply);
    return true;
  }
  if (msg === "state") {
    reply(lastState);
  }
});
