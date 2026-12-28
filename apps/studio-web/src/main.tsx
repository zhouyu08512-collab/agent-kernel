import { installOperations } from "./localOperations.ts";
import React from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { studioStore } from "./store";
import "./tokens.css";
import "./styles.css";
import "./controls.css";
import "./shell.css";
import "./chat.css";
import "./settings.css";

const rootEl = document.getElementById("root");
if (rootEl) {
  installOperations(events => studioStore.api("/api/diagnostics/local", {
    method:"POST", keepalive:true, body:JSON.stringify({op:"record", events})
  }));
  createRoot(rootEl).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>
  );
}
