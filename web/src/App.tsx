import { lazy, Suspense, useEffect } from "react";
import { useShallow } from "zustand/react/shallow";
import { AppShell } from "@/components/AppShell";
import { api, isTauriRuntime } from "@/lib/tauri";
import { HomePage } from "@/pages/HomePage";
import { useAppStore } from "@/store/useAppStore";

const BgmPage = lazy(() => import("@/pages/BgmPage").then((m) => ({ default: m.BgmPage })));
const ChaptersPage = lazy(() =>
  import("@/pages/ChaptersPage").then((m) => ({ default: m.ChaptersPage }))
);
const QueuePage = lazy(() =>
  import("@/pages/QueuePage").then((m) => ({ default: m.QueuePage }))
);
const ReviewPage = lazy(() =>
  import("@/pages/ReviewPage").then((m) => ({ default: m.ReviewPage }))
);
const RolesPage = lazy(() =>
  import("@/pages/RolesPage").then((m) => ({ default: m.RolesPage }))
);
const SettingsPage = lazy(() =>
  import("@/pages/SettingsPage").then((m) => ({ default: m.SettingsPage }))
);

export function App() {
  const {
    nav,
    init,
    upsertQueueSnapshot,
    handleQueueFinished,
    pushLlmTrace,
    pushFishTrace,
    pushImageTrace,
  } = useAppStore(
    useShallow((s) => ({
      nav: s.nav,
      init: s.init,
      upsertQueueSnapshot: s.upsertQueueSnapshot,
      handleQueueFinished: s.handleQueueFinished,
      pushLlmTrace: s.pushLlmTrace,
      pushFishTrace: s.pushFishTrace,
      pushImageTrace: s.pushImageTrace,
    }))
  );

  useEffect(() => {
    void init();
    if (!isTauriRuntime()) return;

    let disposed = false;
    const unlisteners: (() => void)[] = [];
    const register = (p: Promise<() => void>) => {
      p.then((u) => {
        if (disposed) {
          u();
        } else {
          unlisteners.push(u);
        }
      }).catch(() => {});
    };

    register(api.onPipelineProgress((snap) => upsertQueueSnapshot(snap)));
    register(api.onPipelineFinished((ev) => void handleQueueFinished(ev)));
    register(api.onLlmTrace((ev) => pushLlmTrace(ev)));
    register(api.onFishTrace((ev) => pushFishTrace(ev)));
    register(api.onImageTrace((ev) => pushImageTrace(ev)));

    return () => {
      disposed = true;
      for (const u of unlisteners) u();
      unlisteners.length = 0;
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

  return (
    <AppShell>
      <Suspense
        fallback={
          <div className="flex h-full items-center justify-center text-sm text-[var(--nv-text-muted)]">
            页面加载中...
          </div>
        }
      >
        {renderPage()}
      </Suspense>
    </AppShell>
  );
}

export default App;
