/** Browser entry point. Mounts the React workbench into `index.html`. */

import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { AppShell } from "@features/shared/components/app-shell";
import "./styles.css";

const root = document.getElementById("root");

if (!root) {
  throw new Error("index.html has no #root element");
}

createRoot(root).render(
  <StrictMode>
    <AppShell />
  </StrictMode>,
);
