// Registers the service worker (production builds only) and shows an update prompt when a new
// build is waiting. Offline use: after the first visit, the app, the engine and the examples load
// from the cache.
import "./pwa.css";

function prompt(onReload: () => void): void {
  const box = document.createElement("div");
  box.className = "pwa-update";
  box.setAttribute("role", "status");
  const text = document.createElement("span");
  text.textContent = "A new version of the playground is available.";
  const reload = document.createElement("button");
  reload.type = "button";
  reload.className = "primary";
  reload.textContent = "Reload";
  reload.addEventListener("click", onReload);
  const later = document.createElement("button");
  later.type = "button";
  later.textContent = "Later";
  later.addEventListener("click", () => box.remove());
  box.append(text, reload, later);
  document.body.append(box);
}

export function registerServiceWorker(opts: { showPrompt?: boolean; root?: string } = {}): void {
  if (!import.meta.env.PROD || !("serviceWorker" in navigator)) return;
  const showPrompt = opts.showPrompt ?? true;
  window.addEventListener("load", async () => {
    let reg: ServiceWorkerRegistration;
    try {
      reg = await navigator.serviceWorker.register((opts.root ?? "./")+"sw.js");
    } catch {
      return; // e.g. file:// or a private window: the page works without it
    }
    if (!reg) return; // worker registration disabled by the browser
    // Reload only after the user accepted the update (the first install also changes the
    // controller, through clients.claim(), and must not reload the page).
    let accepted = false;
    navigator.serviceWorker.addEventListener("controllerchange", () => {
      if (accepted) {
        accepted = false;
        location.reload();
      }
    });
    const offer = (w: ServiceWorker) => {
      // The first install has no old version to replace: no prompt.
      if (showPrompt && navigator.serviceWorker.controller) prompt(() => {
        accepted = true;
        w.postMessage("skip-waiting");
      });
    };
    if (reg.waiting) offer(reg.waiting);
    reg.addEventListener("updatefound", () => {
      const w = reg.installing;
      w?.addEventListener("statechange", () => {
        if (w.state === "installed") offer(w);
      });
    });
  });
}
