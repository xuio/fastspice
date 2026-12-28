import { registerServiceWorker } from "../pwa/register";
import { installTheme } from "../theme";
import { experiments } from "./catalog";

installTheme(document.querySelector<HTMLSelectElement>("#theme")!, () => {});
const lab = experiments.find((s) => s.path === document.body.dataset.lab);
if (lab) {
  registerServiceWorker({ root: "../" });
  import("./experiments")
    .then(({ start }) => start(lab))
    .catch((e) => {
      document.getElementById("status")!.textContent = "Unable to load FastSpice. Reload to try again.";
      document.getElementById("message")!.textContent = String(e);
    });
}
