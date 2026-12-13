import { createRoot } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";

import App from "./App";

import "./styles/tokens.css";
import "./styles/base.css";
import "./styles/components.css";
import "./styles/eva.css";
import "./styles/module.css";

// StrictMode is intentionally not used: it would mount every module twice and
// therefore start two sandbox instances during development.
const container = document.getElementById("root");
if (!container) {
  throw new Error("root container is missing");
}

const startedAt = performance.now();

createRoot(container).render(<App />);

// The first meaningful frame is the moment the interface became visible.
requestAnimationFrame(() => {
  requestAnimationFrame(() => {
    void invoke("report_first_paint", { elapsedMs: performance.now() - startedAt }).catch(
      () => {
        // The interface works without the report; it is a measurement only.
      },
    );
  });
});
