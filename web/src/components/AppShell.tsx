import type { ReactNode } from "react";
import { useShallow } from "zustand/react/shallow";
import {
  BookOpen,
  FileEdit,
  Globe,
  Headphones,
  Home,
  ListChecks,
  Minimize2,
  Moon,
  Music,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  Search,
  Settings,
  Sparkles,
  Sun,
  Users,
} from "lucide-react";
import { UiConfirmDialog } from "@/components/ui";
import { api } from "@/lib/tauri";
import { useAppStore, type NavKey } from "@/store/useAppStore";
import { AudioPlayerDock } from "./AudioPlayerDock";
import { NewProjectDialog } from "./NewProjectDialog";
import { ToastHost } from "./ToastHost";
import { UpdateDialog } from "./UpdateDialog";

const NAV_ITEMS: { key: NavKey; label: string; icon: typeof Home }[] = [
  { key: "home", label: "首页书架", icon: Home },
  { key: "chapters", label: "章节管理", icon: BookOpen },
  { key: "roles", label: "角色与选角", icon: Users },
  { key: "review", label: "剧本审校", icon: FileEdit },
  { key: "bgm", label: "背景音乐", icon: Music },
  { key: "queue", label: "合成队列", icon: ListChecks },
  { key: "settings", label: "系统设置", icon: Settings },
];

export function AppShell({ children }: { children: ReactNode }) {
  const {
    nav,
    setNav,
    sidebarCollapsed,
    toggleSidebar,
    searchQuery,
    setSearchQuery,
    setShowNewProjectDialog,
    availableUpdate,
    setShowUpdateDialog,
    confirmDialog,
    resolveConfirm,
    activeProject,
    config,
    proxyRoutes,
    refreshProxyRoutes,
    queues,
    activeQueueId,
    toggleTheme,
    bootstrap,
    notify,
  } = useAppStore(
    useShallow((s) => ({
      nav: s.nav,
      setNav: s.setNav,
      sidebarCollapsed: s.sidebarCollapsed,
      toggleSidebar: s.toggleSidebar,
      searchQuery: s.searchQuery,
      setSearchQuery: s.setSearchQuery,
      setShowNewProjectDialog: s.setShowNewProjectDialog,
      availableUpdate: s.availableUpdate,
      setShowUpdateDialog: s.setShowUpdateDialog,
      confirmDialog: s.confirmDialog,
      resolveConfirm: s.resolveConfirm,
      activeProject: s.activeProject,
      config: s.config,
      proxyRoutes: s.proxyRoutes,
      refreshProxyRoutes: s.refreshProxyRoutes,
      queues: s.queues,
      activeQueueId: s.activeQueueId,
      toggleTheme: s.toggleTheme,
      bootstrap: s.bootstrap,
      notify: s.notify,
    }))
  );

  const runningQueues = queues.filter((q) => q.is_running);
  const currentQueue =
    queues.find((q) => q.queue_id === activeQueueId) ?? runningQueues[0] ?? queues[0] ?? null;

  const isDark = config?.theme === "dark";
  const llmRoute = proxyRoutes?.[0];
  const fishRoute = proxyRoutes?.[1];
  const proxyActive = Boolean(llmRoute?.uses_proxy || fishRoute?.uses_proxy);
  const activeProxyAddr = (fishRoute?.effective_proxy || llmRoute?.effective_proxy || "")
    .replace(/^https?:\/\//i, "")
    .replace(/^socks5h?:\/\//i, "socks5://");
  const proxyTooltip = proxyRoutes
    ? `LLM：${llmRoute?.uses_proxy ? llmRoute.effective_proxy : "直连"}（${llmRoute?.reason}）\nFish：${
        fishRoute?.uses_proxy ? fishRoute.effective_proxy : "直连"
      }（${fishRoute?.reason}）\n点击重新检测系统代理并打开代理设置`
    : "查看或刷新系统代理设置";

  return (
    <div className="flex h-full flex-col bg-[var(--nv-canvas)] text-[var(--nv-text)]">
      {/* 顶部工作台导航栏 */}
      <header className="flex h-13 shrink-0 items-center gap-3 border-b border-[var(--nv-border)] bg-[var(--nv-surface)] px-4">
        <div className="flex w-52 items-center gap-2.5">
          <button
            onClick={toggleSidebar}
            title="折叠/展开侧边栏"
            className="rounded-lg p-1.5 text-[var(--nv-text-muted)] transition hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)]"
          >
            {sidebarCollapsed ? <PanelLeftOpen className="h-4 w-4" /> : <PanelLeftClose className="h-4 w-4" />}
          </button>
          <div className="flex h-7 w-7 items-center justify-center rounded-lg bg-[var(--nv-primary)] text-white shadow-sm">
            <Headphones className="h-4 w-4" />
          </div>
          <span className="text-[15px] font-semibold tracking-tight">NovelVoice</span>
          <span className="rounded-md bg-[var(--nv-primary-soft)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--nv-primary)]">
            v{bootstrap?.version ?? "2.0"}
          </span>
        </div>

        {/* 全局搜索 */}
        <div className="relative flex-1 max-w-md">
          <Search className="pointer-events-none absolute top-1/2 left-3 h-4 w-4 -translate-y-1/2 text-[var(--nv-text-muted)]" />
          <input
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="搜索章节标题、卷名或角色..."
            className="h-9 w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] pr-3 pl-9 text-sm outline-none transition focus:border-[var(--nv-primary)] focus:bg-[var(--nv-surface)]"
          />
        </div>

        <div className="ml-auto flex items-center gap-2.5">
          {availableUpdate?.has_update && (
            <button
              onClick={() => setShowUpdateDialog(true)}
              title={`发现新版本 v${availableUpdate.latest_version}，点击查看更新说明并一键无损升级`}
              className="inline-flex items-center gap-1.5 rounded-full border border-[var(--nv-primary)]/45 bg-[var(--nv-primary-soft)] px-3 py-1 text-xs font-semibold text-[var(--nv-primary)] shadow-xs transition hover:bg-[var(--nv-primary)] hover:text-white"
            >
              <Sparkles className="h-3.5 w-3.5" />
              <span>新版本 v{availableUpdate.latest_version}</span>
            </button>
          )}

          {activeProject && (
            <button
              onClick={() => setNav("chapters")}
              className="flex max-w-xs items-center gap-2 rounded-full border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-1 text-xs font-medium transition hover:border-[var(--nv-primary)]"
            >
              <span className="h-2 w-2 rounded-full bg-[var(--nv-success)]" />
              <span className="truncate">{activeProject.book.title}</span>
              <span className="text-[var(--nv-text-muted)]">
                · {activeProject.chapters.length} 章
              </span>
            </button>
          )}

          <button
            onClick={() => {
              void refreshProxyRoutes();
              setNav("settings");
            }}
            title={proxyTooltip}
            className={`flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-xs transition ${
              proxyActive
                ? "border-[var(--nv-primary)]/40 bg-[var(--nv-primary-soft)]/60 text-[var(--nv-primary)]"
                : "border-[var(--nv-border)] text-[var(--nv-text-muted)] hover:border-[var(--nv-primary)] hover:text-[var(--nv-text)]"
            }`}
          >
            <Globe className="h-3.5 w-3.5" />
            <span className="max-w-[160px] truncate">
              {proxyActive ? `代理 ${activeProxyAddr || "已启用"}` : "直连"}
            </span>
          </button>

          <button
            onClick={() => void api.hideToTray().catch((err) => notify("warning", String(err)))}
            title="最小化到系统托盘（后台任务继续运行，点击托盘图标可随时恢复）"
            className="flex h-8 w-8 items-center justify-center rounded-xl border border-[var(--nv-border)] text-[var(--nv-text-muted)] transition hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)]"
          >
            <Minimize2 className="h-4 w-4" />
          </button>

          <button
            onClick={toggleTheme}
            title="切换浅色 / 深色主题"
            className="flex h-8 w-8 items-center justify-center rounded-xl border border-[var(--nv-border)] text-[var(--nv-text-muted)] transition hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)]"
          >
            {isDark ? <Sun className="h-4 w-4" /> : <Moon className="h-4 w-4" />}
          </button>
        </div>
      </header>

      {/* 主体：左侧导航 + 右侧工作区 */}
      <div className="flex min-h-0 flex-1 overflow-hidden p-3 gap-3">
        <aside
          className={`flex shrink-0 flex-col gap-2 transition-all duration-200 ${
            sidebarCollapsed ? "w-15" : "w-52"
          }`}
        >
          <button
            onClick={() => setShowNewProjectDialog(true)}
            className="flex h-11 items-center justify-center gap-2 rounded-xl bg-[var(--nv-primary)] px-3 text-sm font-medium text-white shadow-sm transition hover:bg-[var(--nv-primary-hover)]"
          >
            <Plus className="h-4 w-4 shrink-0" />
            {!sidebarCollapsed && <span>新建小说项目</span>}
          </button>

          <nav className="mt-1 flex flex-1 flex-col gap-1">
            {NAV_ITEMS.map(({ key, label, icon: Icon }) => {
              const active = nav === key;
              return (
                <button
                  key={key}
                  onClick={() => setNav(key)}
                  title={sidebarCollapsed ? label : undefined}
                  className={`flex items-center gap-3 rounded-xl px-3 py-2.5 text-sm font-medium transition ${
                    active
                      ? "bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                      : "text-[var(--nv-text-muted)] hover:bg-[var(--nv-surface)] hover:text-[var(--nv-text)]"
                  } ${sidebarCollapsed ? "justify-center px-0" : ""}`}
                >
                  <Icon className="h-4 w-4 shrink-0" />
                  {!sidebarCollapsed && <span className="truncate">{label}</span>}
                </button>
              );
            })}
          </nav>

          {/* 左下角多队列实时流水线迷你状态卡 */}
          {!sidebarCollapsed && (
            <button
              onClick={() => setNav("queue")}
              className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] p-3 text-left transition hover:border-[var(--nv-primary)]"
            >
              <div className="flex items-center justify-between text-xs font-medium">
                <span>
                  {runningQueues.length > 0
                    ? `运行中 ${runningQueues.length} 队列`
                    : queues.length > 0
                      ? `队列记录 (${queues.length})`
                      : "多队列流水线"}
                </span>
                <span className="tabular-nums text-[var(--nv-primary)]">
                  {currentQueue ? `${currentQueue.overall_percent}%` : "空闲"}
                </span>
              </div>
              <div className="mt-2 h-1.5 overflow-hidden rounded-full bg-[var(--nv-canvas)]">
                <div
                  className="h-full rounded-full bg-[var(--nv-primary)] transition-all duration-300"
                  style={{ width: `${currentQueue?.overall_percent ?? 0}%` }}
                />
              </div>
              <div className="mt-1.5 truncate text-[11px] text-[var(--nv-text-muted)]">
                {currentQueue
                  ? `《${currentQueue.book_title}》${currentQueue.summary_text}`
                  : "支持同书/多书并发独立队列监控"}
              </div>
            </button>
          )}
        </aside>

        {/* 主工作区大圆角画布 */}
        <main className="flex min-w-0 flex-1 flex-col overflow-hidden rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface)] shadow-xs">
          {children}
        </main>
      </div>

      <AudioPlayerDock />
      <NewProjectDialog />
      <UpdateDialog />
      {confirmDialog && (
        <UiConfirmDialog
          open
          title={confirmDialog.title}
          description={confirmDialog.description}
          confirmLabel={confirmDialog.confirmLabel}
          cancelLabel={confirmDialog.cancelLabel}
          tone={confirmDialog.tone}
          onConfirm={() => resolveConfirm(true)}
          onCancel={() => resolveConfirm(false)}
        />
      )}
      <ToastHost />
    </div>
  );
}
