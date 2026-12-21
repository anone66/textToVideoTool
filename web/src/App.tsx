import { useEffect } from "react";
import { AppShell } from "@/components/AppShell";
import { api, isTauriRuntime } from "@/lib/tauri";
import { BgmPage } from "@/pages/BgmPage";
import { ChaptersPage } from "@/pages/ChaptersPage";
import { HomePage } from "@/pages/HomePage";
import { QueuePage } from "@/pages/QueuePage";
import { ReviewPage } from "@/pages/ReviewPage";
import { RolesPage } from "@/pages/RolesPage";
import { SettingsPage } from "@/pages/SettingsPage";
import { useAppStore } from "@/store/useAppStore";

export function App() {
  const {
    nav,
    init,
    upsertQueueSnapshot,
    handleQueueFinished,
    pushLlmTrace,
    pushFishTrace,
    pushImageTrace,
  } = useAppStore();

  useEffect(() => {
    void init();
    if (!isTauriRuntime()) return;

    const unlisteners: (() => void)[] = [];
    api.onPipelineProgress((snap) => upsertQueueSnapshot(snap)).then((u) => unlisteners.push(u));
    api.onPipelineFinished((ev) => void handleQueueFinished(ev)).then((u) => unlisteners.push(u));
    api.onLlmTrace((ev) => pushLlmTrace(ev)).then((u) => unlisteners.push(u));
    api.onFishTrace((ev) => pushFishTrace(ev)).then((u) => unlisteners.push(u));
    api.onImageTrace((ev) => pushImageTrace(ev)).then((u) => unlisteners.push(u));

    return () => {
      for (const u of unlisteners) u();
    };
  }, [init, upsertQueueSnapshot, handleQueueFinished, pushLlmTrace, pushFishTrace, pushImageTrace]);

  const renderPage = () => {
    switch (nav) {
      case "home":
        return <HomePage />;
      case "chapters":
        return <ChaptersPage />;
      case "roles":
        return <RolesPage />;
      case "review":
        return <ReviewPage />;
      case "bgm":
        return <BgmPage />;
      case "queue":
        return <QueuePage />;
      case "settings":
        return <SettingsPage />;
    }
  };

  return <AppShell>{renderPage()}</AppShell>;
}

export default App;
