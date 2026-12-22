import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./fonts.css";
import "./styles.css";
import App from "./App";
import {
  chooseMode, clearDevice, deviceProtocols, deviceSocketUrl, readDevice, saveDevice, socketUrl, startCore, stopCore,
  keyRefused, takePairCode, takeToken, type StoredDevice,
} from "./core";
import { normalizeLang, TextContext, translator } from "./i18n";
import Pairing from "./components/Pairing";

const root = createRoot(document.getElementById("root")!);
const t = translator(normalizeLang(localStorage.getItem("orkestra.lang")));
document.documentElement.dataset.theme = localStorage.getItem("orkestra.theme") === "light" ? "light" : "dark";

function renderApp() {
  root.render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}

// Device mode: the key goes in the socket's protocol list. A socket that never opens may mean a
// revoked key OR an unreachable computer (phone off Wi-Fi, computer asleep). The browser does not
// say which, so the core is asked over HTTP: only its 401 answer forgets the key; a network
// failure keeps the key and the socket keeps retrying (İ4-47: "Adam tekrar bağlanabilsin").
function startDevice(device: StoredDevice) {
  startCore({
    url: deviceSocketUrl(location),
    protocols: deviceProtocols(device.key),
    onRefused: () => {
      void keyRefused(device.key).then((refused) => {
        if (!refused) return;
        clearDevice(localStorage);
        stopCore();
        renderPairing(null, t("pair.invalid_key"));
      });
    },
  });
  renderApp();
}


function renderPairing(code: string | null, note: string | null) {
  root.render(
    <TextContext.Provider value={t}>
      <Pairing
        initialCode={code}
        note={note}
        onPaired={(device) => {
          saveDevice(localStorage, device);
          startDevice(device);
        }}
      />
    </TextContext.Provider>,
  );
}

const token = takeToken();
const pairCode = takePairCode();
const mode = chooseMode(token, readDevice(localStorage));

if (mode.kind === "desktop") {
  startCore({ url: socketUrl(mode.token) });
  renderApp();
} else if (mode.kind === "device") {
  startDevice(mode.device);
} else {
  renderPairing(pairCode, null);
}
