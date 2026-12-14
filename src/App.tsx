import { useBeforeQuit } from "./useBeforeQuit";
import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import type { ReactNode } from "react";
import {
  Check,
  Crosshair,
  Gauge,
  Info,
  Keyboard,
  LayoutGrid,
  MousePointer2,
  Rocket,
  Settings,
  KeyRound,
  Search,
  AlertTriangle,
  ArrowUpCircle,
} from "lucide-react";

import {
  checkUpdate,
  downloadUpdate,
  getSnapshot,
  installDownloaded,
  onUpdateStatus,
  updateStatus,
  openConfigFolder,
  refreshLayout,
  saveConfig,
  setAutostart,
  showTriggerOverlay,
  takePendingPage,
} from "./api";
import type { Config, Snapshot } from "./types";
import {
  AboutPage,
  EdgePage,
  LauncherPage,
  DesktopPage,
  GeneralPage,
  GesturePage,
  HotkeysPage,
  KeyboardPage,
  Overview,
} from "./pages";
import type { Patch } from "./pages";
import { TitleBar } from "./components/TitleBar";

import { Dialog } from "./components/ui";
import { SettingsSearch, pages, launcherTabs, type Destination, type Page, type LauncherTab, type EdgeTab } from "./settings/navigation";

/// Where the updater currently is: nothing, a version to grab, up to date,
/// downloading, a package waiting for a restart, or a failure worth showing.
type UpdatePhase =
  | "idle"
  | "checking"
  | "available"
  | "current"
  | "downloading"
  | "ready"
  | "error";

const subtitles: Partial<Record<Page, string>> = {
  overview: "管理工具和快捷键",
  edge: "将鼠标移到屏幕边缘，切换虚拟桌面",
  launcher: "管理文件、网页和便签",
  desktop: "在桌面上查看文件夹，按规则整理文件",
  gestures: "在文件区按住鼠标右键，向左或向右滑动",
  hotkeys: "在任意应用中使用的组合键",
};

export default function App() {
  const [page, setPage] = useState<Page>("overview");
  const mainRef = useRef<HTMLElement>(null);
  const [launcherTab, setLauncherTab] = useState<LauncherTab>("layout");
  const [edgeTab, setEdgeTab] = useState<EdgeTab>("trigger");
  const [searching, setSearching] = useState(false);
  const [destination, setDestination] = useState<Destination | null>(null);
  const goTo = (item: Destination) => {
    setSearching(false);
    if (item.page === "launcher") setLauncherTab(item.tab);
    if (item.page === "edge") setEdgeTab(item.tab);
    setPage(item.page);
    setDestination({ ...item });
  };
  const applyNavigate = useCallback((payload: { page: string; tab: string | null } | null) => {
    const target = payload?.page ?? "overview";
    const tab = launcherTabs.find(x => x.value === payload?.tab);
    if (target === "launcher" && tab) setLauncherTab(tab.value);
    if (!Object.hasOwn(pages, target)) return;
    setSearching(false);
    setPage(target as Page);
  }, []);

  // 换页回到顶部：滚动容器是 .main，不重置的话新页面会停在上
  // 一页的滚动位置，从半截卡片开始看。
  useEffect(() => {
    const main = mainRef.current;
    if (main) main.scrollTop = 0;
  }, [page]);

  useEffect(() => {
    if (!destination) return;
    const frame = requestAnimationFrame(() => {
      const main = mainRef.current;
      if (!main) return;
      const match = Array.from(main.querySelectorAll<HTMLElement>("[data-setting]"))
        .find(el => el.dataset.setting === (destination.target ?? destination.title));
      if (match) {
        const details = match.closest("details");
        if (details) details.open = true;
        match.tabIndex = -1;
        match.focus({ preventScroll: true });
        match.scrollIntoView({ block: "center" });
        if (!window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
          match.animate([{ backgroundColor: "var(--highlight)" }, { backgroundColor: "transparent" }], 1500);
        }
      } else {
        main.scrollTop = 0;
        main.querySelector<HTMLElement>("h1")?.focus({ preventScroll: true });
      }
      setDestination(null);
    });
    return () => cancelAnimationFrame(frame);
  }, [destination]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!configRef.current?.ui.onboarded || event.defaultPrevented || event.isComposing || !event.ctrlKey || event.shiftKey || event.altKey
          || event.key.toLowerCase() !== "k" || document.querySelector("dialog[open], [data-recording]")) return;
      event.preventDefault();
      setSearching(true);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // 面板里点「去设置」：切到指定页面（可带 tab）。
  useEffect(() => {
    let alive = true;
    let dispose: (() => void) | undefined;
    void listen<{ page: string; tab: string | null } | null>("navigate", (event) => {
      applyNavigate(event.payload);
    }).then((fn) => {
      // 监听是异步拿到的：effect 可能已经拆掉（开发模式下还会连跑两遍），
      // 这时候再挂上就永远没人注销了。
      if (alive) dispose = fn;
      else fn();
    });
    return () => {
      alive = false;
      dispose?.();
    };
  }, [applyNavigate]);
  // 这次窗口是「点设置」临时建出来的：真正要打开的那一页存在后端，
  // 挂载时来取一次——之前主窗口不在时那个事件发给空气，点了没反应。
  useEffect(() => {
    void takePendingPage()
      .then((pending) => {
        if (pending) applyNavigate({ page: pending[0], tab: pending[1] });
      })
      .catch(() => {});
  }, [applyNavigate]);
  const [snap, setSnap] = useState<Snapshot | null>(null);
  const [config, setConfig] = useState<Config | null>(null);
  const [error, setError] = useState<string | null>(null);
  // 设置是防抖静默保存的：给用户一个「正在保存 / 已保存」的回音，
  // 免得改完开关不知道到底写没写进去。
  const [saveState, setSaveState] = useState<"idle" | "saving" | "saved">("idle");
  const saveStateTimer = useRef<number | undefined>(undefined);

  const [updatePhase, setUpdatePhase] = useState<UpdatePhase>("idle");
  const [updateVersion, setUpdateVersion] = useState<string | null>(null);
  const [updateProgress, setUpdateProgress] = useState<number | null>(null);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const [updateNotes, setUpdateNotes] = useState("");
  const [updateDate, setUpdateDate] = useState("");
  const [updateCheckedAt, setUpdateCheckedAt] = useState<number | null>(null);

  // 再查一次的时候要不要保留当前进度：包已经下好（ready）或正在下的时候
  // 一律不回到 checking —— 否则查完又变成 available，会重新下载一遍，
  // 「更新并重启」也跟着消失。
  const updatePhaseRef = useRef<UpdatePhase>("idle");
  useEffect(() => {
    updatePhaseRef.current = updatePhase;
  }, [updatePhase]);

  const runCheck = useCallback(async (silent: boolean) => {
    const stable =
      updatePhaseRef.current === "downloading" || updatePhaseRef.current === "ready";
    if (!stable) setUpdatePhase("checking");
    setUpdateError(null);
    try {
      const info = await checkUpdate();
      if (!info) {
        if (!stable) {
          setUpdateVersion(null);
          setUpdateNotes("");
          setUpdateDate("");
          setUpdatePhase("current");
        }
        setUpdateCheckedAt(Date.now());
        return;
      }
      if (stable) return;
      setUpdateVersion(info.version);
      setUpdateNotes(info.notes ?? "");
      setUpdateDate(info.date ?? "");
      setUpdateCheckedAt(Date.now());
      if (!stable) setUpdatePhase("available");
    } catch (reason) {
      setUpdateError(String(reason));
      // A failed automatic check should stay quiet; a manual one should not.
      if (!stable) setUpdatePhase(silent ? "idle" : "error");
    }
  }, []);

  const runDownload = useCallback(async () => {
    setUpdatePhase("downloading");
    setUpdateProgress(0);
    try {
      const downloaded = await downloadUpdate(setUpdateProgress);
      setUpdateVersion(downloaded.version);
      setUpdateNotes(downloaded.notes ?? "");
      setUpdateDate(downloaded.date ?? "");
      setUpdateProgress(100);
      setUpdatePhase("ready");
    } catch (reason) {
      setUpdateError(String(reason));
      setUpdatePhase("error");
    }
  }, []);

  const runInstall = useCallback(async () => {
    try {
      // Hands the package to NSIS, which replaces the files and restarts us.
      if (updateVersion) await installDownloaded(updateVersion);
    } catch (reason) {
      setUpdateError(String(reason));
      setUpdatePhase("error");
    }
  }, [updateVersion]);

  // Silent update: as soon as a newer version is known, fetch it in the
  // background. The sidebar then only ever offers a single「安装」action.
  useEffect(() => {
    if (updatePhase !== "available" || !updateVersion) return;
    // 配置还没加载时 `dismissedVersion` 是 undefined：这时候判断「被忽略了没有」
    // 一定不相等，会照样把用户忽略掉的版本下载一遍。
    if (!config) return;
    if (updateVersion === config.updates.dismissedVersion) return;
    void runDownload();
  }, [updatePhase, updateVersion, config?.updates.dismissedVersion, runDownload]);

  // The process checks once at startup; windows read that cached result and
  // follow the live event, so opening the window costs no network round trip.
  useEffect(() => {
    let alive = true;
    let unlisten: (() => void) | undefined;

    const applyStatus = (status: {
      version: string | null;
      error?: string | null;
      checkedAt?: number;
      notes?: string | null;
      date?: string | null;
    }) => {
      if (!alive) return;
      if (status.checkedAt && status.checkedAt > 0) {
        setUpdateCheckedAt(status.checkedAt * 1000);
      }
      if (status.version) {
        if (updatePhaseRef.current === "ready" || updatePhaseRef.current === "downloading") return;
        setUpdateVersion(status.version);
        setUpdateNotes(status.notes ?? "");
        setUpdateDate(status.date ?? "");
        setUpdateError(null);
        setUpdatePhase((phase) =>
          phase === "downloading" || phase === "ready" ? phase : "available",
        );
      } else {
        setUpdateError(status.error ?? null);
        setUpdatePhase((phase) => {
          if (phase === "downloading" || phase === "ready") return phase;
          // 查过（哪怕没查到）就算「已是最新」，没查过才什么都不说。
          return status.checkedAt && status.checkedAt > 0 ? "current" : "idle";
        });
      }
    };

    void (async () => {
      try {
        applyStatus(await updateStatus());
      } catch {
        // A failed read only means no hint; the user can still check manually.
      }
      if (!alive) return;
      unlisten = await onUpdateStatus(applyStatus);
    })();

    return () => {
      alive = false;
      unlisten?.();
    };
  }, []);

  const configRef = useRef<Config | null>(null);
  const saveTimer = useRef<number | undefined>(undefined);
  const saveInFlight = useRef(false);
  const edits = useRef<Record<string, unknown>>({});
  const revision = useRef(0);
  const writes = useRef(Promise.resolve());
  const saveNow = useRef<(() => void) | null>(null);
  const saveFailed = useRef(false);
  useBeforeQuit(async () => {
    window.clearTimeout(saveTimer.current);
    saveNow.current?.();
    const queued = writes.current;
    await queued;
    return !saveNow.current && queued === writes.current && !saveFailed.current;
  });
  // 保存期间后端发来的 config-changed 不能直接丢掉：存完要把后端那份重读回来，
  // 否则下一次保存还会拿旧快照把同步设置之类的字段盖回去。
  const configDirty = useRef(false);

  useEffect(() => {
    let alive = true;
    let timer: number | undefined;

    const poll = async () => {
      try {
        const next = await getSnapshot(configRef.current);
        if (!alive) return;
        setSnap(next);
        if (!configRef.current) {
          configRef.current = next.config;
          setConfig(next.config);
        }
      } catch (reason) {
        if (alive) setError(`读取设置失败：${String(reason)}`);
      }
      // The layout diagram polls the cursor on its own; this only refreshes
      // config/stats, so it can be slow.
      if (alive) timer = window.setTimeout(poll, 500);
    };

    void poll();
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, []);



  // 后端有些命令会绕过前端直接改配置（同步设置、面板折叠）。
  // 收到通知就重读一份，否则这边手里那份旧配置在下次保存时会把刚改的
  // 字段整份盖回去——比如填好的 WebDAV 地址、刚编辑的话术。
  useEffect(() => {
    let alive = true;
    let dispose: (() => void) | undefined;
    void listen("config-changed", () => {
      // 自己刚改的还没落盘：等这笔存完再说，别把正在输入的盖掉。
      if (saveTimer.current !== undefined || saveInFlight.current) {
        configDirty.current = true;
        return;
      }
      const requested = ++revision.current;
      void getSnapshot()
        .then((next) => {
          if (!alive || requested !== revision.current) return;
          setSnap(next);
          configRef.current = next.config;
          setConfig(next.config);
        })
        .catch(() => {});
    }).then((fn) => {
      if (alive) dispose = fn;
      else fn();
    });
    return () => {
      alive = false;
      dispose?.();
    };
  }, []);

  const update = useCallback((input: Patch | ((current: Config) => Patch | null)) => {
    const current = configRef.current;
    if (!current) return;
    // 也接受「按最新配置算补丁」的写法：网络请求之类的异步回调里，
    // 闭包拿到的列表可能已经过时，整份写回去会把中间做过的改动冲掉。
    const patch = typeof input === "function" ? input(current) : input;
    if (!patch) return;
    // 防抖窗口内合并各分组的修改，绝不把其他窗口的旧快照写回。
    revision.current++;
    for (const [group, value] of Object.entries(patch)) {
      if (value === undefined) continue;
      edits.current[group] = typeof value === "object" && value !== null
        ? { ...(edits.current[group] as object | undefined), ...value }
        : value;
    }
    const next: Config = {
      ...current,
      ...patch,
      trigger: { ...current.trigger, ...patch.trigger },
      guard: { ...current.guard, ...patch.guard },
      hotkeys: { ...current.hotkeys, ...patch.hotkeys },
      launcher: { ...current.launcher, ...patch.launcher },
      notes: { ...current.notes, ...patch.notes },
      // 桌面格子整段也要展开合并：漏了这一行，每次保存都会把 desktop 丢掉。
      desktop: { ...current.desktop, ...patch.desktop },
      profiles: { ...current.profiles, ...patch.profiles },
      keyboard: { ...current.keyboard, ...patch.keyboard },
      updates: { ...current.updates, ...patch.updates },
      ui: { ...current.ui, ...patch.ui },
    };
    configRef.current = next;
    setConfig(next);
    setSaveState("saving");
    window.clearTimeout(saveStateTimer.current);
    window.clearTimeout(saveTimer.current);
    saveNow.current = () => {
      saveNow.current = null;
      saveTimer.current = undefined;
      saveInFlight.current = true;
      const change = edits.current;
      edits.current = {};
      const submitted = revision.current;
      writes.current = writes.current.then(async () => {
        try {
          await saveConfig(next, change);
          saveFailed.current = false;
          if (revision.current === submitted) {
            setError(null);
            setSaveState("saved");
            saveStateTimer.current = window.setTimeout(() => setSaveState("idle"), 1600);
          }
        } catch (reason) {
          saveFailed.current = true;
          setError(`保存失败：${String(reason)}`);
          setSaveState("idle");
          configDirty.current = true;
        } finally {
          if (revision.current === submitted || saveTimer.current !== undefined) saveInFlight.current = false;
        }
        if (revision.current !== submitted || !configDirty.current) return;
        configDirty.current = false;
        const fresh = await getSnapshot().catch(() => null);
        if (!fresh || revision.current !== submitted) return;
        configRef.current = fresh.config;
        setConfig(fresh.config);
        setSnap(fresh);
      });
    };
    saveTimer.current = window.setTimeout(saveNow.current, 300);
  }, []);

  useEffect(() => {
    const apply = () => {
      const preference = config?.ui.theme ?? "system";
      const dark =
        preference === "dark" ||
        (preference === "system" &&
          window.matchMedia("(prefers-color-scheme: dark)").matches);
      document.documentElement.dataset.theme = dark ? "dark" : "light";
    };
    apply();
    const query = window.matchMedia("(prefers-color-scheme: dark)");
    query.addEventListener("change", apply);
    return () => query.removeEventListener("change", apply);
  }, [config?.ui.theme]);

  // 引导里选哪个工具就进哪一页，进去就能直接配置。
  const finishOnboarding = (target: Tool) => {
    update({ ui: { onboarded: true } });
    setPage(target);
  };

  const skipOnboarding = () => {
    update({ ui: { onboarded: true } });
  };

  const status = snap
    ? snap.paused
      ? "已暂停"
      : config?.enabled
        ? "运行中"
        : "已关闭"
    : "加载中";
  const statusClass = snap?.paused ? "warn" : config?.enabled ? "ok" : "";
  // 概览列出四个工具，状态就别只报边缘那一个。
  const enabledTools = config
    ? [
        config.enabled,
        config.launcher.enabled,
        config.desktop.enabled,
        config.keyboard.enabled,
      ].filter(Boolean).length
    : 0;

  const showOnboarding = snap !== null && config !== null && !config.ui.onboarded;

  // A dismissed version stays quiet until a different one shows up.
  const updateDismissed =
    updateVersion !== null && updateVersion === config?.updates.dismissedVersion;
  // Downloading is invisible on purpose: the pill appears only when the
  // package is on disk and one click finishes the job.
  const showUpdatePill =
    updatePhase === "error" || (updatePhase === "ready" && !updateDismissed);

  return (
    <div className="app">
      <TitleBar />
      <div className="shell">
      <aside className="sidebar" aria-label="设置导航">
        <button className="search-trigger" type="button" aria-keyshortcuts="Control+k" onClick={() => setSearching(true)}>
          <Search size={15}/><span>搜索设置</span><kbd>Ctrl K</kbd>
        </button>
        <div className="nav-group">
          <NavItem page="overview" current={page} onClick={setPage} icon={<Gauge size={16} />} label={pages.overview} />
        </div>

        <div className="nav-group">
          <div className="nav-label">工具</div>
          {/* 工具关掉了也留着入口：设置里才能把它再打开。 */}
          <NavItem page="launcher" current={page} onClick={setPage} icon={<Rocket size={16} />} label={pages.launcher} />
          <NavItem page="edge" current={page} onClick={setPage} icon={<Crosshair size={16} />} label={pages.edge} />
          <NavItem page="desktop" current={page} onClick={setPage} icon={<LayoutGrid size={16} />} label={pages.desktop} />
          <NavItem page="keyboard" current={page} onClick={setPage} icon={<Keyboard size={16} />} label={pages.keyboard} />
        </div>

        <div className="nav-group">
          <div className="nav-label">偏好设置</div>
          <NavItem page="hotkeys" current={page} onClick={setPage} icon={<KeyRound size={16} />} label={pages.hotkeys} />
          {/* 快捷面板和桌面格子共用一份手势设置，所以不算某一个工具的，跟热键一起放在这里。 */}
          <NavItem page="gestures" current={page} onClick={setPage} icon={<MousePointer2 size={16} />} label={pages.gestures} />
          <NavItem page="general" current={page} onClick={setPage} icon={<Settings size={16} />} label={pages.general} />
          <NavItem page="about" current={page} onClick={setPage} icon={<Info size={16} />} label={pages.about} />
        </div>

        <div className="sidebar-bottom">
        {showUpdatePill && (
          <div className={`update-pill ${updatePhase}`}>
            {updatePhase === "ready" ? (
              <>
                {/* 侧栏底部很窄：只留按钮，版本号放 title 里（下面也写着当前版本）。 */}
                <button
                  type="button"
                  className="btn primary update-install"
                  title={`安装新版本 ${updateVersion} 并重启`}
                  onClick={() => void runInstall()}
                >
                  <ArrowUpCircle size={13} strokeWidth={2.2} />
                  更新并重启
                </button>
                <button
                  type="button"
                  className="update-dismiss"
                  title="忽略这个版本"
                  aria-label="忽略这个版本"
                  onClick={() => {
                    update({ updates: { dismissedVersion: updateVersion ?? "" } });
                  }}
                >
                  ×
                </button>
              </>
            ) : (
              <button
                type="button"
                className="update-action"
                onClick={() => setPage("about")}
              >
                <AlertTriangle size={14} />
                <span>更新失败，点此查看</span>
              </button>
            )}
          </div>
        )}

        <div className="sidebar-foot">{snap ? `HexBench  ${snap.version}` : "HexBench"}</div>
        </div>
      </aside>

      <main className="main" ref={mainRef}>
        <header className="page-head">
          <div>
            <h1 tabIndex={-1}>{pages[page]}</h1>
            {subtitles[page] && (
              <div className="sub">{subtitles[page]}</div>
            )}
          </div>
          <div className="page-head-side">
            {saveState !== "idle" && (
              <span className={`save-state ${saveState}`} aria-live="polite">
                {saveState === "saving" ? "保存中…" : <><Check size={14} aria-hidden />已保存</>}
              </span>
            )}
            {page === "overview" ? (
              <div className="status" title="工具启用情况">
                <i className={`dot ${enabledTools === 4 ? "ok" : ""}`} />
                {enabledTools} / 4 个工具已启用
              </div>
            ) : page === "edge" ? (
              <div className="status" title="边缘切换引擎的状态">
                <i className={`dot ${statusClass}`} />
                边缘切换 · {status}
              </div>
            ) : null}
          </div>
        </header>

        <div className="page" key={page}>
        {error && <div className="error" role="alert">{error}</div>}

        {!snap || !config ? (
          <div className="card">正在读取状态…</div>
        ) : page === "overview" ? (
          <Overview snap={snap} config={config} update={update} onOpen={setPage} onPick={goTo} />
        ) : page === "edge" ? (
          <EdgePage
            tab={edgeTab}
            setTab={setEdgeTab}
            config={config}
            update={update}
            monitors={snap.monitors}
            onPreview={() => {
              void showTriggerOverlay().catch((reason) => setError(String(reason)));
            }}
          />
        ) : page === "keyboard" ? (
          <KeyboardPage config={config} update={update} snap={snap} />
        ) : page === "launcher" ? (
          <LauncherPage
            config={config}
            update={update}
            tab={launcherTab}
            onTabChange={setLauncherTab}
          />

        ) : page === "desktop" ? (
          <DesktopPage config={config} update={update} monitors={snap.monitors} />
        ) : page === "gestures" ? (
          <GesturePage config={config} update={update} />
        ) : page === "hotkeys" ? (
          <HotkeysPage config={config} update={update} snap={snap} />
        ) : page === "general" ? (
          <GeneralPage
            config={config}
            update={update}
            snap={snap}
            onAutostart={(value) => {
              void setAutostart(value).catch((reason) => setError(String(reason)));
            }}
            onRefresh={() => void refreshLayout()}
            onOpenFolder={() => void openConfigFolder()}
          />
        ) : (
          <AboutPage
            snap={snap}
            updateState={{
              phase: updatePhase,
              version: updateVersion,
              progress: updateProgress,
              error: updateError,
              notes: updateNotes,
              date: updateDate,
              checkedAt: updateCheckedAt,
            }}
            onCheck={() => void runCheck(false)}
            onDownload={() => void runDownload()}
            onInstall={() => void runInstall()}
          />
        )}
        </div>
      </main>
      </div>

      {searching && !showOnboarding && <SettingsSearch onCancel={() => setSearching(false)} onPick={goTo} />}
      {showOnboarding && (
        <Onboarding
          hotkey={config?.hotkeys.launcher ?? ""}
          onPick={finishOnboarding}
          onSkip={skipOnboarding}
        />
      )}
    </div>
  );
}

function NavItem({
  page,
  current,
  onClick,
  icon,
  label,
}: {
  page: Page;
  current: Page;
  onClick: (page: Page) => void;
  icon: ReactNode;
  label: string;
}) {
  return (
    <button
      type="button"
      aria-current={page === current ? "page" : undefined}
      className={`nav-item ${page === current ? "active" : ""}`}
      onClick={() => onClick(page)}
    >
      {icon}
      {label}
    </button>
  );
}

/** 首次引导：四个工具各给一条入口，而不是只讲边缘切换。 */
type Tool = "launcher" | "edge" | "desktop" | "keyboard";
const ONBOARD_TOOLS: Array<{
  target: Tool;
  icon: ReactNode;
  name: string;
  hint: string;
  action: string;
}> = [
  {
    target: "launcher",
    icon: <Rocket size={18} />,
    name: "快捷面板",
    hint: "用快捷键打开文件、网页和便签",
    action: "设置",
  },
  {
    target: "edge",
    icon: <Crosshair size={18} />,
    name: "边缘切换",
    hint: "将鼠标移到屏幕边缘，切换虚拟桌面",
    action: "设置",
  },
  {
    target: "desktop",
    icon: <LayoutGrid size={18} />,
    name: "桌面格子",
    hint: "把文件夹固定在桌面，按规则整理文件",
    action: "设置",
  },
  {
    target: "keyboard",
    icon: <Keyboard size={18} />,
    name: "虚拟键盘",
    hint: "点击屏幕键盘输入文字，或录制常用组合键",
    action: "设置",
  },
];

function Onboarding({
  hotkey,
  onPick,
  onSkip,
}: {
  hotkey: string;
  onPick: (target: Tool) => void;
  onSkip: () => void;
}) {
  return (
    <Dialog title="欢迎使用 HexBench" className="onboarding" onCancel={onSkip}>
        <h2>欢迎使用 HexBench</h2>
        <p>选择一个工具开始设置，或先查看概览。所有工具都可以单独开关。</p>
        <div className="onboard-list">
          {ONBOARD_TOOLS.map((tool) => (
            <button
              type="button"
              key={tool.target}
              className="onboard-row"
              onClick={() => onPick(tool.target)}
            >
              <span className="onboard-icon">{tool.icon}</span>
              <span className="onboard-text">
                <span className="onboard-name">
                  {tool.name}
                  {tool.target === "launcher" && hotkey && <kbd>{hotkey}</kbd>}
                </span>
                <span className="onboard-hint">{tool.hint}</span>
              </span>
              <span className="onboard-go">{tool.action}</span>
            </button>
          ))}
        </div>

        <div className="modal-actions">
          <button type="button" className="btn" onClick={onSkip}>
            查看概览
          </button>
        </div>
    </Dialog>
  );
}
