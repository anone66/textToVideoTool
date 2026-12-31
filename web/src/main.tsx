import { lazy, StrictMode, Suspense } from "react";
import { createRoot } from "react-dom/client";
import "./index.css";

const isTrayPopoverView =
  typeof window !== "undefined" &&
  new URLSearchParams(window.location.search).get("view") === "tray";

const RootApp = lazy(() =>
  isTrayPopoverView
    ? import("./components/TrayPopoverApp").then((m) => ({ default: m.TrayPopoverApp }))
    : import("./App").then((m) => ({ default: m.App }))
);

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Suspense fallback={null}>
      <RootApp />
    </Suspense>
  </StrictMode>
);
