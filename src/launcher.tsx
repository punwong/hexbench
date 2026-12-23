import { useBeforeQuit } from "./useBeforeQuit";
import { appendImages } from "./notes/attachments";
import "./shell";
import { isInside, parentOf, folderOf } from "./launcher/paths";
import { PREVIEW_WARM, useLauncherIcons } from "./launcher/useLauncherIcons";
import { cleanRenameDraft, isImeKey, renameSelection } from "./launcher/rename";
import { streamDirectory } from "./launcher/streamDirectory";

import React, {
  Fragment,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import ReactDOM from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
// 界面图标统一用 lucide：设置页、呼出面板、桌面格子（原生层由
// `scripts/gen-icons.mjs` 从同一套图标生成）都是这一套形状。
import {
  ArrowDownWideNarrow,
  LayoutGrid,
  List,
  Pin,
  Redo2,
  Search,
  X,
  Undo2,
} from "lucide-react";
import {
  GRID_CELL_W,
  GRID_GAP,
  GRID_PAD,
  GRID_TILE_H,
  ICON_BASE,
  LIST_GAP,
  LIST_PAD,
  LIST_ROW_H,
  SORT_KEYS,
  SORT_LABELS,
  ZOOM_DEFAULT,
  clampZoom,
  displayName,
  folderLabel,
  formatDate,
  formatSize,
  sortItems,
  stepZoom,
  type LauncherItem,
  type SortKey,
} from "./fileview";
import { watchTheme } from "./theme";
import { useTextHistory } from "./notehistory";
import { GESTURE_DEFAULT, useMouseGestures, type GestureSettings } from "./gesture";

/** "top:0;left:8px" → { top: "0", left: "8px" }，省得写 8 组 style 对象。 */
function cssFrom(source: string): Record<string, string> {
  return Object.fromEntries(
    source
      .split(";")
      .filter(Boolean)
      .map((pair) => {
        const [name, value] = pair.split(":");
        return [name.replace(/-(\w)/g, (_, letter: string) => letter.toUpperCase()), value];
      }),
  );
}

/// 除了屏幕上可见的，再多要一屏多的图标：滚下去的时候已经准备好了。
const ICON_LOOKAHEAD = 96;

type Category = { name: string; path: string; count: number; hidden: boolean };
type LauncherRoot = {
  root: string;
  /** 「全部」要不要出现在侧边栏 */
  allVisible: boolean;
  categories: Category[];
  /** 常用文件夹，顺序就是侧边栏顺序 */
  folders: string[];
  /** 网址分组 */
  sites: Array<{ name: string; url: string }>;
  /** 设置里的「内置网页」开关：开着就默认展开右侧栏 */
  webEnabled: boolean;
  /** 设置里的「收藏」开关：关掉就不显示收藏那一栏 */
  notesEnabled: boolean;
  notesSendEnter: boolean;
  /** 已经钉在桌面上的笔记 id */
  notesPinned: string[];
  view: string;
  sortKey: string;
  sortDir: number;
  /** 快速访问那一组单独记的视图 / 排序 */
  pinnedView: string;
  pinnedSortKey: string;
  pinnedSortDir: number;
  /** 文件区排版缩放的百分比（100 默认 / 最小，最多 150） */
  viewZoom: number;
  pinnedViewZoom: number;
  /** 快速访问是否已经单独设过；没设过就跟着分类那套走 */
  pinnedViewSet: boolean;
  rememberLocation: boolean;
  lastKind: string;
  lastBase: string;
  lastLabel: string;
  lastPath: string;
  /** 上次停在「快速访问」那一行 */
  lastPinned: boolean;
  /** 文件区右键滑动的手势设置 */
  gestures: GestureSettings;
};

/** 面板现在浏览的是哪一片区域。 */
type Scope =
  | { kind: "all" }
  /** 一棵真实的目录树：某个分类，或者一个常用文件夹。 */
  | { kind: "folder"; base: string; label: string; pinned?: boolean }
  /** 收藏：不经过文件系统浏览，直接列笔记。 */
  | { kind: "notes" };

/** 收藏的一条笔记（和后端 `NoteSummary` 对应）。 */
type NoteImage = { name: string; path: string };
type NoteSummary = {
  id: string;
  title: string;
  preview: string;
  images: NoteImage[];
  modified: number;
};
type NoteFile = { id: string; title: string; body: string; modified: number };
type ImportOutcome = { note: NoteSummary; imported: number; skipped: number };

/** 正在编辑的笔记：`id` 为 null 表示还没落盘的新笔记。正文在撤销记录里。 */
type NoteDraft = { id: string | null; title: string };

type Snapshot = { scope: Scope; path: string };

/** 面板的显示方式。快速启动（分类）和快速访问（钉住的文件夹）各记一套。 */
type ViewPref = {
  view: "grid" | "list";
  sort: { key: SortKey; dir: 1 | -1 };
  zoom: number;
};

/** 把后端存的字符串读成一套能直接用的显示方式（不认识的字段退回默认）。 */
function readPref(view: string, sortKey: string, sortDir: number, zoom: number): ViewPref {
  const key = SORT_KEYS.find((entry) => entry === sortKey) ?? "name";
  return {
    view: view === "list" ? "list" : "grid",
    sort: { key, dir: sortDir === -1 ? -1 : 1 },
    zoom: clampZoom(zoom),
  };
}

/**
 * 呼出面板。
 *
 * 布局跟主设置窗口一致：左侧一整条导航，右侧上方是「前进 / 后退 / 上一级 +
 * 面包屑 + 排序」，下面是网格，底部状态。分类、全部、中转站共用同一套浏览
 * 模型：双击文件夹进去，面包屑点任意一节跳回那一层。
 */
function Launcher() {
  const inputRef = useRef<HTMLInputElement>(null);
  const ctxMenuRef = useRef<HTMLDivElement | null>(null);
  const gridRef = useRef<HTMLDivElement>(null);

  // 数据
  const [root, setRoot] = useState<LauncherRoot>({
    root: "",
    allVisible: false,
    categories: [],
    folders: [],
    sites: [],
    webEnabled: false,
    notesEnabled: false,
    notesSendEnter: false,
    notesPinned: [],
    view: "grid",
    sortKey: "name",
    sortDir: 1,
    pinnedView: "grid",
    pinnedSortKey: "name",
    pinnedSortDir: 1,
    viewZoom: ZOOM_DEFAULT,
    pinnedViewZoom: ZOOM_DEFAULT,
    pinnedViewSet: false,
    rememberLocation: false,
    lastKind: "",
    lastBase: "",
    lastLabel: "",
    lastPath: "",
    lastPinned: false,
    gestures: GESTURE_DEFAULT,
  });
  const [allCache, setAllCache] = useState<Record<string, LauncherItem[]>>({});
  const [items, setItems] = useState<LauncherItem[]>([]);
  const [loading, setLoading] = useState(false);
  const {
    iconByPath, iconRef, iconReady, pendingIcons, pendingAhead,
    warmPaths, warmIcon, fillIcons, forgetIcon,
  } = useLauncherIcons();
  // 上一次真正换了目录时的 scope/path：刷新（文件监听、拖拽结束）只重读内容，
  // 不该把用户滚到的位置弹回顶部。
  const viewKeyRef = useRef("");
  // 虚拟滚动：只渲染视口里的几行，几千项的目录也不会把 DOM 撑爆。
  const [viewport, setViewport] = useState({ width: 0, height: 0, scrollTop: 0 });

  // 每次呼出都重播一次入场：窗口是常驻的，页面的 CSS 动画只在加载时跑一次，
  // 不重挂的话第一回之后就是「啪」地出现。后端 reveal 完发 launcher-shown。
  const paletteRef = useRef<HTMLDivElement | null>(null);
  const playEnter = useCallback(() => {
    const element = paletteRef.current;
    if (!element) return;
    // 系统里关了动画就什么都不做，面板直接出现。
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    // 用 Web Animations 而不是切换 CSS 类：摘类的那一帧会露出完全不透明的
    // 面板，再淡入就是「闪一下」。这里直接从 0 开始。
    element.animate([{ opacity: 0 }, { opacity: 1 }], {
      duration: 140,
      easing: "cubic-bezier(0.2, 0, 0, 1)",
    });
  }, []);
  useLayoutEffect(() => {
    playEnter();
    let alive = true;
    const stop = listen("launcher-shown", () => {
      if (alive) playEnter();
    });
    return () => {
      alive = false;
      void stop.then((unlisten) => unlisten());
    };
  }, [playEnter]);

  // 导航
  const [scope, setScope] = useState<Scope>({ kind: "all" });
  const [path, setPath] = useState("");
  const [backStack, setBackStack] = useState<Snapshot[]>([]);
  const [forwardStack, setForwardStack] = useState<Snapshot[]>([]);

  // 视图
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState(-1);
  // 多选：picked 是真正被选中的路径集合，selected 只是键盘/悬停的光标。
  const [picked, setPicked] = useState<Set<string>>(() => new Set());
  // 拖拽悬停在哪一行/格子上（只对文件夹有意义）
  const [dropTarget, setDropTarget] = useState<string | null>(null);
  // 拖着文件压在面包屑上：高亮那一段，松手就移进那一层。
  const [dropCrumb, setDropCrumb] = useState<string | null>(null);
  // 正在面板里看的内嵌网页；null = 文件视图
  // 站点图标：抓一次就缓存，标签页直接用。
  const [siteIcons, setSiteIcons] = useState<Record<string, string>>({});
  // 侧边栏右键菜单 + 内联输入（新建 / 重命名分类）
  const [sideMenu, setSideMenu] = useState<{
    x: number;
    y: number;
    path: string;
    label: string;
  } | null>(null);
  const [sideInput, setSideInput] = useState<{
    kind: "new" | "rename";
    path: string;
    value: string;
  } | null>(null);

  // ---------- 收藏 ----------
  const [notes, setNotes] = useState<NoteSummary[]>([]);
  const [notesLoading, setNotesLoading] = useState(false);
  // 正在编辑的笔记；null = 编辑器关着。
  const [draft, setDraft] = useState<NoteDraft | null>(null);
  // 编辑器是什么时候打开的：单击卡片就编辑，双击的第二下会落到刚出来的遮罩上，
  // 刚打开的这一小会儿不认「点外面关闭」，不然一双击编辑器就闪没了。
  const draftOpenedAt = useRef(0);
  /// 草稿的「代」：切换草稿时加一，用来丢弃排队里属于上一份的自动保存。
  const draftGeneration = useRef(0);
  // 正文的撤销 / 重做：编辑器没有保存按钮，撤销就是唯一的退路。
  const noteBody = useTextHistory("");
  const noteBodyRef = useRef("");
  noteBodyRef.current = noteBody.value;
  // 正在保存到哪个 id。新建笔记第一次保存后才落盘，后续排队的保存都接着它写。
  const noteSaveIdRef = useRef<string | null>(null);
  const noteSavedRef = useRef({ title: "", body: "" });
  const pendingImages = useRef(0);
  const noteSaveChain = useRef<Promise<void>>(Promise.resolve());
  const [noteSave, setNoteSave] = useState<"saved" | "saving" | "error">("saved");
  // 发送中的笔记 id：按钮上转圈，避免连点发两遍。
  const [sendingNote, setSendingNote] = useState<string | null>(null);
  // 拖着图片悬在哪张卡片上；null = 空白处（新建）。
  const [noteDrop, setNoteDrop] = useState<string | null>(null);
  // 删除要点两下：第一下变成「确认删除」。
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const notesToken = useRef(0);
  // 面板收起时草稿还开着（点到了别的窗口）：下次呼出要留在收藏里，
  // 不能把位置还原成某个文件目录，否则编辑器会浮在一个不相干的列表上。
  const draftRef = useRef<NoteDraft | null>(null);
  useEffect(() => {
    draftRef.current = draft;
  }, [draft]);
  // 拖放回调在挂载时注册，读不到最新状态：把「现在是不是收藏视图」和
  // 「把图放进收藏」放进来。
  const noteDropRef = useRef<(x: number, y: number, paths: string[]) => boolean>(() => false);
  const noteHoverRef = useRef<(x: number, y: number) => boolean>(() => false);
  // 搬完文件逼加载器重跑一次：目录内容已经变了。
  const [loadTick, setLoadTick] = useState(0);
  // 顶部飘一句提示：改名/移动失败时得让人看见原因。
  const [toast, setToast] = useState<string | null>(null);
  const toastTimer = useRef<number>(0);
  const showToast = useCallback((message: string) => {
    setToast(message);
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 2800);
  }, []);
  const anchor = useRef(-1);
  const [marquee, setMarquee] = useState<{
    left: number;
    top: number;
    width: number;
    height: number;
  } | null>(null);
  const marqueeRef = useRef<{ x: number; y: number; base: Set<string> } | null>(null);
  const [sort, setSort] = useState<{ key: SortKey; dir: 1 | -1 }>({ key: "name", dir: 1 });
  const [view, setView] = useState<"grid" | "list">("grid");
  // 文件区排版缩放（百分比）。滚轮监听挂在原生事件上，经 zoomRef 读最新值。
  const [zoom, setZoomState] = useState(ZOOM_DEFAULT);
  const zoomRef = useRef(ZOOM_DEFAULT);
  const setZoom = useCallback((value: number) => {
    const next = clampZoom(value);
    zoomRef.current = next;
    setZoomState(next);
  }, []);
  // 每个文件在面板里被打开过几次，「使用频率」排序按它来。
  const [usage, setUsage] = useState<Record<string, number>>({});
  // 两份显示方式：切到哪一组就套哪一份，改的时候也只记回自己那份。
  const viewPrefs = useRef<{ plain: ViewPref; pinned: ViewPref }>({
    plain: { view: "grid", sort: { key: "name", dir: 1 }, zoom: ZOOM_DEFAULT },
    pinned: { view: "grid", sort: { key: "name", dir: 1 }, zoom: ZOOM_DEFAULT },
  });
  // 快速访问那套是不是已经单独设过：没设过就先跟着分类走。
  const pinnedViewSet = useRef(false);
  // 后端那套显示方式读进来之前不保存：否则开 panel 时的默认 100% 会把存着的缩放盖掉。
  const restoredRef = useRef(false);
  const [sortMenu, setSortMenu] = useState(false);
  // 排序菜单和列表列名共用：点同一列反转方向，换一列从升序开始。
  const chooseSort = useCallback((key: SortKey) => {
    setSort((previous) =>
      previous.key === key
        ? { ...previous, dir: previous.dir === 1 ? -1 : 1 }
        : // 使用频率默认降序：最常打开的排最前面。
          { key, dir: key === "frequent" ? -1 : 1 },
    );
  }, []);

  // 视口尺寸变化（切网格/列表、窗口拉大、滚动条出现）都要重新算可视范围。
  useEffect(() => {
    const element = gridRef.current;
    if (!element) return;
    const measure = () =>
      setViewport((previous) => {
        const next = {
          width: element.clientWidth,
          height: element.clientHeight,
          scrollTop: element.scrollTop,
        };
        return previous.width === next.width &&
          previous.height === next.height &&
          previous.scrollTop === next.scrollTop
          ? previous
          : next;
      });
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [view]);

  const hoverArmed = useRef(false);
  const [editing, setEditing] = useState<{ path: string; name: string } | null>(null);
  const editingPathRef = useRef<string | null>(null);
  const renameIsDirRef = useRef(false);
  const [renaming, setRenaming] = useState(false);
  const renameBusyRef = useRef(false);
  const skipCommit = useRef(false);
  const composingRef = useRef(false);
  const [renameFocusTick, setRenameFocusTick] = useState(0);
  const renameInputRef = useRef<HTMLTextAreaElement | null>(null);

  const beginRename = useCallback((path: string, name: string, isDir = false) => {
    editingPathRef.current = path;
    renameIsDirRef.current = isDir;
    composingRef.current = false;
    skipCommit.current = false;
    setRenaming(renameBusyRef.current);
    setEditing({ path, name });
  }, []);

  // 拖放回调是在挂载时注册的，读不到最新状态，用 ref 兜住。
  const shownRef = useRef<LauncherItem[]>([]);
  const currentDirRef = useRef("");
  const refreshRef = useRef<() => void>(() => {});
  const showToastRef = useRef<(message: string) => void>(() => {});
  // 拖拽时回调闭包里读不到最新状态：把「当前分类」和「点某个分类要做什么」放进来。
  const activeIdRef = useRef("__all__");
  // 拖拽进行中：主线程被 DoDragDrop 占着，取目录的命令发不出去。
  const dragActiveRef = useRef(false);
  // 最后一次收到拖拽坐标的时间：拖拽结束的通知偶尔会丢（拖到窗口外松手、
  // 拖拽被系统取消），只看布尔值会让面板一直不刷新，所以要能自己过期。
  const dragSeenAt = useRef(0);
  const sidesRef = useRef<Record<string, () => void>>({});
  // 面板开着的时候，每一组（分类 / 快速访问里钉住的文件夹）各自记住走到哪一层：
  // 进了子文件夹，切到别的组再切回来，还停在原来那一层，不会退回顶级。
  const folderMemory = useRef<Record<string, string>>({});
  // 刚处理过的落点：同一次拖放可能被两条路径报回来两次，只认第一次。
  const lastDropRef = useRef({ key: "", at: 0 });
  // 每次呼出面板都要把没结束的手势丢掉；钩子定义在下面，这里只留个槽位。
  const resetGestureRef = useRef<() => void>(() => {});
  const base = scope.kind === "folder" ? scope.base : "";
  // 收藏不是目录：这里留空，拖放就不会误把文件移进某个文件夹。
  const currentDir =
    scope.kind === "folder" ? path || scope.base : scope.kind === "all" ? root.root : "";

  const reload = useCallback(async (dropStale = false): Promise<LauncherRoot | null> => {
    const listing = await invoke<LauncherRoot>("launcher_categories");
    setRoot(listing);
    const loaded: Record<string, LauncherItem[]> = {};
    if (listing.categories.length <= 12) {
      for (const category of listing.categories) {
        loaded[category.path] = await invoke<LauncherItem[]>("launcher_items", {
          path: category.path,
          withIcons: false,
        });
      }
    }
    // 分类的列表在这里重读了一遍；钉住的文件夹（以及预读过的其它目录）不在
    // 分类里，上面没碰它们。文件被移动 / 粘贴 / 新建之后，缓存里的旧列表
    // 不能再拿去画界面了——目标目录里明明已经有文件，面板却显示「文件夹为空」。
    // 丢掉这些条目，让读取重新来一遍；纯呼出时保留，首屏才不用等。
    setAllCache(dropStale ? () => loaded : (previous) => ({ ...previous, ...loaded }));
    return listing;
  }, []);

  // 只恢复侧栏仍可见的位置，用户主动隐藏「全部」时优先打开首个可见分类。
  const restore = useCallback(
    (listing: LauncherRoot | null) => {
      const base = listing?.lastBase ?? "";
      const category = listing?.categories.find(item => !item.hidden && item.path === base);
      const pinned = !!(base && listing && listing.folders.includes(base) && (listing.lastPinned || !category));
      const restoreFolder = listing?.rememberLocation && listing.lastKind === "folder" && (pinned || !!category);
      const first = listing && !listing.allVisible && !restoreFolder
        ? listing.categories.find(item => !item.hidden) : undefined;
      const fallback = listing && !listing.allVisible && !restoreFolder && !first
        ? listing.folders[0] : undefined;
      if (listing) {
        const plain = readPref(listing.view, listing.sortKey, listing.sortDir, listing.viewZoom);
        viewPrefs.current = {
          plain,
          pinned: readPref(
            listing.pinnedView,
            listing.pinnedSortKey,
            listing.pinnedSortDir,
            listing.pinnedViewZoom,
          ),
        };
        pinnedViewSet.current = listing.pinnedViewSet;
        // 上次停在快速访问里就套那一套，否则用分类的。
        const pinnedRestore = (restoreFolder && pinned) || !!fallback;
        const pref =
          pinnedRestore && pinnedViewSet.current ? viewPrefs.current.pinned : plain;
        setView(pref.view);
        setSort(pref.sort);
        setZoom(pref.zoom);
        restoredRef.current = true;
      }
      if (listing && restoreFolder) {
        setScope({ kind: "folder", base, label: listing.lastLabel || folderLabel(base), pinned });
        setPath(listing.lastPath || base);
        return;
      }
      const folder = first?.path ?? fallback;
      if (folder) {
        setScope({ kind: "folder", base: folder, label: first?.name ?? folderLabel(folder), pinned: !first });
        setPath(folder);
        return;
      }
      setScope({ kind: "all" });
      setPath("");
    },
    [],
  );

  useEffect(() => {
    void reload().then(restore);
  }, [reload, restore]);


  // 拖拽到面板上：高亮光标下的文件夹，松手就移进去。
  useEffect(() => {
    const disposers: Array<() => void> = [];
    let disposed = false;
    /**
     * 注册监听；effect 已经拆掉的话，监听一到手就注销。
     *
     * `listen` 是异步的：cleanup 常在这个 promise 返回之前就跑完了，那时
     * disposers 还是空的，监听就留在页面里。开发模式下 effect 会连着跑两遍，
     * 于是同一次拖放被处理两次——第二次去移动已经挪走的文件，
     * 就弹出「文件已经不在了」。
     */
    const on = <T,>(name: string, handler: (event: { payload: T }) => void) => {
      void listen<T>(name, handler).then((fn) => {
        if (disposed) fn();
        else disposers.push(fn);
      });
    };
    // 面板自己的拖放目标收不到 OLE 事件，光标位置由后端发过来。
    // 后端给的是**客户区**坐标（物理像素），除以缩放就是页面里 elementFromPoint
    // 要的坐标。千万别在这里减 window.screenX/screenY：面板每次呼出都会挪到
    // 鼠标旁边，页面里的 screenX/screenY 挪完不更新，减出来整体偏掉，
    // 拖着文件指哪都不亮。
    const toClient = (x: number, y: number) => {
      const ratio = window.devicePixelRatio || 1;
      return { x: x / ratio, y: y / ratio };
    };
    const folderAtClient = (x: number, y: number) => {
      const node = document.elementFromPoint(x, y);
      const row = node?.closest<HTMLElement>("[data-index]");
      if (!row) return null;
      const item = shownRef.current[Number(row.dataset.index)];
      return item && item.isDir ? item : null;
    };
    /** 光标下面是侧边栏的哪一项（id 用来比高亮，path 用来当落点）。 */
    const sideAtClient = (x: number, y: number): { id: string; path: string } | null => {
      const node = document.elementFromPoint(x, y);
      const side = node?.closest<HTMLElement>("[data-side]");
      if (!side?.dataset.side) return null;
      return { id: side.dataset.side, path: side.dataset.path ?? "" };
    };
    /** 光标压在面包屑的哪一段上：那是要移进去的上一级目录。 */
    const crumbAtClient = (x: number, y: number): string | null => {
      const node = document.elementFromPoint(x, y);
      return node?.closest<HTMLElement>("[data-crumb]")?.dataset.crumb ?? null;
    };
    /** 松手：落在侧边栏分类或文件夹格子上就移进去，落在空白就放进当前目录。 */
    const dropInto = (x: number, y: number, paths: string[], copy: boolean) => {
      // 同一次拖放有可能被两条路径报回来（拖拽结束时的兜底判断、面板自己的
      // 拖放目标）。只认第一次：第二次的源文件已经不在了，会白弹一个错误。
      const point = toClient(x, y);
      const folder = folderAtClient(point.x, point.y);
      const side = sideAtClient(point.x, point.y);
      const crumb = crumbAtClient(point.x, point.y);
      const dest = crumb || side?.path || folder?.path || currentDirRef.current;
      // 去重键要带上目标目录：同一批文件 800ms 内先后放进两个分类是两次真实的
      // 操作，只按路径去重会把第二次吞掉。
      const key = `${paths.join("|")}@${dest ?? ""}`;
      const now = Date.now();
      if (key === lastDropRef.current.key && now - lastDropRef.current.at < 800) return;
      lastDropRef.current = { key, at: now };
      dragActiveRef.current = false;
      setLoadTick((tick) => tick + 1);
      setDropTarget(null);
      setDropCrumb(null);
      // 收藏视图里拖进来的是图片：落到卡片上就追加，落到空白就新建一条。
      // 绝不能走下面的 launcher_move_into——浏览器的临时文件会被搬走。
      if (noteDropRef.current(point.x, point.y, paths)) {
        setNoteDrop(null);
        return;
      }
      // 面包屑优先：拖到「上一级」那一段上松手，就移进那一层。
      if (!dest) return;
      // 拖过侧栏会切换目录并重置搜索框。此刻 Ctrl+Z 应撤销文件操作。
      inputEditingRef.current = false;
      void invoke(copy ? "launcher_copy_into" : "launcher_move_into", { dest, paths })
        .then(() => {
          // 移走的文件不在这个目录了：选中集合里的旧路径要去掉，
          // 否则接着按 Delete / 复制会拿已经不存在的位置去操作。
          setPicked((previous) => {
            if (!paths.some((path) => previous.has(path))) return previous;
            const next = new Set(previous);
            for (const path of paths) next.delete(path);
            return next;
          });
          refreshRef.current();
        })
        .catch((error) => showToastRef.current(String(error)));
    };
    on<{ x: number; y: number }>("launcher-drag-pos", (event) => {
      // 松手之后轮询线程还可能补送一帧坐标，那已经不是拖拽了。
      // 再画一次落点高亮，刚清掉的目标会闪回来。
      if (Date.now() - lastDropRef.current.at < 400) return;
      dragSeenAt.current = Date.now();
      const point = toClient(event.payload.x, event.payload.y);
      // 收藏视图：只在卡片之间亮落点，不切侧边栏，也不把临时文件移进目录。
      if (noteHoverRef.current(point.x, point.y)) {
        setDropTarget(null);
        setDropCrumb(null);
        return;
      }
      setDropTarget(folderAtClient(point.x, point.y)?.path ?? null);
      setDropCrumb(crumbAtClient(point.x, point.y));
      // 拖着东西悬到分类上：切过去，这样才落得进去。
      // 拖拽期间浏览器不发 mouseenter，只能靠后端轮询来的坐标自己判断。
      const side = sideAtClient(point.x, point.y);
      if (side && side.id !== activeIdRef.current) {
        const switchTo = sidesRef.current[side.id];
        if (switchTo) switchTo();
      }
    });
    on<{ x: number; y: number; paths: string[]; copy?: boolean }>("launcher-drag-drop", (event) =>
      dropInto(event.payload.x, event.payload.y, event.payload.paths, !!event.payload.copy),
    );
    // 后端收起面板（切到别的应用）时，把网页状态一起清掉。
    on<null>("launcher-drag-leave", () => {
      dragActiveRef.current = false;
      setLoadTick((tick) => tick + 1);
      setDropTarget(null);
      setDropCrumb(null);
      setNoteDrop(null);
    });
    on<{ x: number; y: number; paths: string[]; copy?: boolean }>("launcher-dropped", (event) =>
      dropInto(event.payload.x, event.payload.y, event.payload.paths, !!event.payload.copy),
    );
    return () => {
      disposed = true;
      disposers.forEach((fn) => fn());
    };
  }, []);

  // 视图 / 排序变化也记下来，只记回当前这一组：快速启动和快速访问分开记。
  const pinnedScope = scope.kind === "folder" && !!scope.pinned;
  useEffect(() => {
    viewPrefs.current[pinnedScope ? "pinned" : "plain"] = { view, sort, zoom };
    if (pinnedScope) pinnedViewSet.current = true;
    if (!restoredRef.current) return;
    const timer = window.setTimeout(() => {
      void invoke("launcher_save_view", {
        view,
        sortKey: sort.key,
        sortDir: sort.dir,
        zoom,
        pinned: pinnedScope,
      }).catch(() => {});
    }, 400);
    return () => window.clearTimeout(timer);
  }, [view, sort.key, sort.dir, zoom, pinnedScope]);

  // 位置变化就记下来（防抖，避免每次点击都写盘）。
  useEffect(() => {
    // 收藏不是目录，别把「上次停在收藏」当成一个能还原的文件夹位置。
    if (!root.rememberLocation || scope.kind === "notes") return;
    const timer = window.setTimeout(() => {
      void invoke("launcher_save_location", {
        kind: scope.kind,
        base: scope.kind === "folder" ? scope.base : "",
        label: scope.kind === "folder" ? scope.label : "",
        path: scope.kind === "folder" ? path : "",
        pinned: scope.kind === "folder" ? !!scope.pinned : false,
      }).catch(() => undefined);
    }, 400);
    return () => window.clearTimeout(timer);
  }, [scope, path, root.rememberLocation]);

  // 读当前这一层：名字流式推过来，图标按可见范围再补。
  useEffect(() => {
    let alive = true;
    const viewKey = `${scope.kind}|${scope.kind === "folder" ? scope.base : ""}|${path}`;
    const newView = viewKey !== viewKeyRef.current;
    viewKeyRef.current = viewKey;
    // 刷新时清空列表会让内容高度塌掉、滚动位置被浏览器夹回顶上；先把位置记下来，
    // 第一页回来后放回去（分页没撑够高度就下一页再试，直到放到位）。
    const keepScroll = newView ? 0 : Math.max(0, gridRef.current?.scrollTop ?? 0);
    let scrollRestored = keepScroll === 0;
    const restoreScroll = () => {
      if (scrollRestored) return;
      const element = gridRef.current;
      if (!element) return;
      element.scrollTop = keepScroll;
      if (Math.abs(element.scrollTop - keepScroll) <= 2) scrollRestored = true;
    };
    // 「这次没取到」只算这一次：切目录、刷新时清掉，下次可见再问一遍 Shell，
    // 别让一次卡顿变成永久回退。
    for (const [iconPath, key] of Object.entries(iconRef.current)) {
      if (key === null) delete iconRef.current[iconPath];
    }
    const run = async () => {
      if (scope.kind === "all" && !path) {
        const all = root.categories.flatMap((category) => allCache[category.path] ?? []);
        if (!alive) return;
        setItems(all);
        setLoading(false);
        return;
      }
      const target = path || (scope.kind === "folder" ? scope.base : "");
      if (!target) {
        setItems([]);
        setLoading(false);
        return;
      }
      // 预读过的分类直接用缓存：拖拽期间主线程被 DoDragDrop 占着，
      // 这时候发命令只会一直卡在「正在读取」。
      const cached = allCache[target];
      if (cached) {
        setItems(cached);
        setLoading(false);
        // 和下面现读一样从顶上开始：换了目录还停在上一个目录的滚动位置上很怪，
        // 而且拖拽预览的缩略图只备了头一屏。只是刷新就保持原位置。
        if (newView && gridRef.current) gridRef.current.scrollTop = 0;
        return;
      }
      // 没缓存又正在拖：保持原样，别转圈，松手后再补。
      // 1.5 秒没有新的拖拽坐标就当拖拽已经结束——拖拽结束事件丢了的时候
      // （拖到窗口外松手、被系统取消）不能一直卡在这里。
      if (dragActiveRef.current && Date.now() - dragSeenAt.current < 1500) {
        setLoading(false);
        return;
      }
      // 先清空：否则切目录时上一个目录的内容会留在屏幕上，搜索就会「搜到别处」。
      setItems([]);
      setLoading(true);
      if (newView && gridRef.current) gridRef.current.scrollTop = 0;
      try {
        await streamDirectory(target, () => alive, (batch) => {
          setItems((previous) => previous.concat(batch));
          requestAnimationFrame(() => {
            if (alive) restoreScroll();
          });
        });
      } catch (error) {
        if (alive) showToastRef.current(String(error));
      } finally {
        if (alive) setLoading(false);
      }
    };
    void run();
    return () => {
      alive = false;
    };
  }, [scope, path, root.categories, allCache, loadTick]);

  // 分类多到没预读全时，搜索期间把缺的补上：不能因为没预读就少搜几个分类。
  useEffect(() => {
    if (!query.trim()) return;
    const missing = root.categories
      .map((category) => category.path)
      .filter((path) => !(path in allCache));
    if (missing.length === 0) return;
    let alive = true;
    void (async () => {
      for (const path of missing) {
        try {
          const list = await invoke<LauncherItem[]>("launcher_items", {
            path,
            withIcons: false,
          });
          if (!alive) return;
          setAllCache((previous) => ({ ...previous, [path]: list }));
        } catch {
          // 读不了就跳过：少一个分类，别把搜索卡住。
        }
      }
    })();
    return () => {
      alive = false;
    };
  }, [query, root.categories, allCache]);

  // 站点图标：每个地址抓一次，抓不到就退化成一个字。
  // 「问过哪些地址」记在 ref 里，不用 state 做去重：用 state 的话每出一个图标
  // 都会重跑这个 effect，而旧一轮还没落地的请求会在清理时被丢掉，最后总有几
  // 个站点一直没图标。
  const siteIconAsked = useRef(new Set<string>());
  useEffect(() => {
    for (const entry of root.sites) {
      const url = entry.url;
      if (!url || siteIcons[url] || siteIconAsked.current.has(url)) continue;
      siteIconAsked.current.add(url);
      void invoke<string>("site_icon", { url })
        .then((icon) => {
          if (!icon) return;
          setSiteIcons((previous) => (previous[url] ? previous : { ...previous, [url]: icon }));
        })
        .catch(() => {});
    }
  }, [root.sites, siteIcons]);

  // 空白处右键：弹资源管理器的「文件夹背景菜单」（新建 / 粘贴 / 属性 / 刷新）。
  useEffect(() => {
    const handler = (event: MouseEvent) => {
      const target = event.target as HTMLElement | null;
      if (!target || !target.closest(".content")) return;
      // 收藏视图没有「当前目录」，空白处不弹资源管理器菜单。
      if (target.closest(".notes, .tile, .row")) return;
      const dir = currentDir || root.root;
      if (!dir) return;
      event.preventDefault();
      void invoke("launcher_background_menu", { path: dir }).catch((error) =>
        showToastRef.current(String(error)),
      );
    };
    document.addEventListener("contextmenu", handler);
    return () => document.removeEventListener("contextmenu", handler);
  }, [currentDir, root.root]);
  // 拖到面板上的文件放进当前浏览的目录。
  useEffect(() => {
    currentDirRef.current = currentDir;
    void invoke("launcher_set_drop_target", { path: currentDir || null }).catch(() => {});
    // 让后端的 watcher 也盯住这一层：停在子目录时外部增删文件也能刷新。
    void invoke("launcher_watch_dir", { path: currentDir || null }).catch(() => {});
  }, [currentDir]);

  // 文件夹变化 / 面板重新呼出：刷新。
  useEffect(() => {
    let disposed = false;
    const disposers: Array<() => void> = [];
    // listen 是异步拿到的：effect 先拆掉时再挂上就没人注销了。
    const bind = <T,>(name: string, handler: (event: { payload: T }) => void) => {
      void listen<T>(name, handler).then((fn) => {
        if (disposed) fn();
        else disposers.push(fn);
      });
    };
    // 目录内容变了：缓存里钉住的文件夹也要作废（见 reload 的注释）。收藏
    // 目录 / 开关也可能刚在设置里改过，顺手重读一遍数量，别等进收藏才更新。
    bind("launcher-changed", () => {
      // 同名文件可能刚被覆盖：图标缓存只认路径，不清掉就永远显示旧缩略图。
      // 后端会按「路径 + 纳秒 mtime」给出新 key，没变的文件拿回同一个 key，代价很小。
      iconRef.current = {};
      void reload(true);
      setLoadTick((tick) => tick + 1);
    });
    // 空白处「新建 ▸ 文件夹 / 文本文档」：后端建好之后直接进改名。
    bind<string>("launcher-rename", (event) => {
      const path = event.payload;
      const name = path.split(/[\\/]/).pop() ?? "";
      const isDir = shownRef.current.find((item) => item.path === path)?.isDir ?? false;
      beginRename(path, name, isDir);
    });
    // 后端呼出时会连发两次（摆好窗口一次、网页窗口也摆好再一次）。这里只认
    // 紧挨着的那一次：两次都跑就是整份重读两遍，还会连着还原两次位置。
    let shownAt = 0;
    bind("launcher-shown", () => {
      const now = Date.now();
      if (now - shownAt < 150) return;
      shownAt = now;
      // 每次呼出都以后端为准，避免「第一次收了、第二次就变不回来」。
      void invoke<boolean>("web_side_state")
        .then((open) => {
          if (!disposed) document.body.classList.toggle("web-open", open);
        })
        .catch(() => {});
      // 收藏目录可能被编辑器 / 同步盘改过，每次呼出也重读一遍。
      setLoadTick((tick) => tick + 1);
      setQuery("");
      setSelected(-1);
      setPicked(new Set());
      anchor.current = -1;
      setBackStack([]);
      setForwardStack([]);
      resetGestureRef.current();
      // 每次呼出都是新的一轮：各组「上次待的那一层」从当前位置重新记。
      folderMemory.current = {};
      hoverArmed.current = false;
      void reload().then((listing) => {
        if (draftRef.current) {
          setScope({ kind: "notes" });
          setPath("");
          setLoadTick((tick) => tick + 1);
          return;
        }
        restore(listing);
      });
    });
    return () => {
      disposed = true;
      disposers.forEach((fn) => fn());
    };
  }, [beginRename, reload, restore]);

  // 侧边栏右键菜单贴在光标处，靠近下边缘 / 右边缘时往里挪，别被面板裁掉。
  useLayoutEffect(() => {
    const node = ctxMenuRef.current;
    if (!node || !sideMenu) return;
    const rect = node.getBoundingClientRect();
    const left = Math.min(sideMenu.x, Math.max(4, window.innerWidth - rect.width - 4));
    const top = Math.min(sideMenu.y, Math.max(4, window.innerHeight - rect.height - 4));
    node.style.left = `${left}px`;
    node.style.top = `${top}px`;
  }, [sideMenu]);

  // 排序菜单：点别处就关掉。
  useEffect(() => {
    if (!sortMenu) return;
    const close = (event: PointerEvent) => {
      if ((event.target as HTMLElement).closest(".sort-wrap")) return;
      setSortMenu(false);
    };
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [sortMenu]);

  // 键盘焦点一直停在搜索框（这样呼出就能直接打字），但「焦点在搜索框」和
  // 「正在编辑搜索词」是两回事：点过条目 / 按方向键选文件之后，Delete 和
  // Ctrl+C 之类的快捷键该作用在文件上；点回搜索框或开始打字才回到编辑文字。
  const inputEditingRef = useRef(true);
  // 每次呼出都能直接打字。
  useEffect(() => {
    let disposed = false;
    let stopFocus: (() => void) | undefined;
    const focusInput = () => {
      // 正在别处输入（改名、笔记标题、分类名）时别把焦点抢走。
      const active = document.activeElement as HTMLElement | null;
      if (
        active &&
        (active.tagName === "INPUT" ||
          active.tagName === "TEXTAREA" ||
          active.isContentEditable)
      ) {
        return;
      }
      // 只把焦点交给搜索框，不动「正在编辑」：窗口焦点回来时如果用户刚点过
      // 文件，Delete / Ctrl+Z 该作用在文件上；真开始打字时 onChange 会自己置位。
      inputRef.current?.focus();
    };
    focusInput();
    window.addEventListener("focus", focusInput);
    // 删文件 / 回收站这类系统操作会让窗口短暂失活再回来，DOM 的 focus 事件
    // 不一定补发；焦点丢了之后紧接着按 Ctrl+Z 就落空。窗口一回来就把焦点还给
    // 搜索框（这是我们自己窗口的事件，不是来抢用户别处的前台）。
    void getCurrentWindow()
      .onFocusChanged(({ payload }) => {
        if (payload) focusInput();
      })
      .then((stop) => {
        if (disposed) stop();
        else stopFocus = stop;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      window.removeEventListener("focus", focusInput);
      stopFocus?.();
    };
  }, []);

  // ---------- 导航 ----------

  const resetView = useCallback(() => {
    setQuery("");
    setSelected(-1);
    setPicked(new Set());
    anchor.current = -1;
    hoverArmed.current = false;
    inputEditingRef.current = !dragActiveRef.current;
    requestAnimationFrame(() => inputRef.current?.focus());
  }, []);

  /**
   * 换组时套上那一组自己记住的显示方式：快速启动一套、快速访问一套。
   * 同一组内部走动（进子文件夹、上下级）套的还是同一份，等于没变。
   */
  const applyView = useCallback((next: Scope) => {
    const pinned = next.kind === "folder" && !!next.pinned;
    const pref =
      pinned && pinnedViewSet.current ? viewPrefs.current.pinned : viewPrefs.current.plain;
    setView(pref.view);
    setSort(pref.sort);
    setZoom(pref.zoom);
  }, [setZoom]);

  const go = useCallback(
    (next: Snapshot) => {
      // 切回文件视图时把内嵌网页关掉。
      setBackStack((previous) => [...previous, { scope, path }]);
      setForwardStack([]);
      setScope(next.scope);
      setPath(next.path);
      applyView(next.scope);
      resetView();
    },
    [scope, path, resetView, applyView],
  );

  const goBack = useCallback(() => {
    const target = backStack[backStack.length - 1];
    if (!target) return;
    setBackStack((previous) => previous.slice(0, -1));
    setForwardStack((forward) => [...forward, { scope, path }]);
    setScope(target.scope);
    setPath(target.path);
    applyView(target.scope);
    resetView();
  }, [backStack, scope, path, resetView, applyView]);

  const goForward = useCallback(() => {
    const target = forwardStack[forwardStack.length - 1];
    if (!target) return;
    setForwardStack((previous) => previous.slice(0, -1));
    setBackStack((back) => [...back, { scope, path }]);
    setScope(target.scope);
    setPath(target.path);
    applyView(target.scope);
    resetView();
  }, [forwardStack, scope, path, resetView, applyView]);

  // ---- 右键手势：按住右键左滑 = 后退、右滑 = 前进 ----
  // 手势本身在 ./gesture 里（桌面格子也用它），这里只提供历史栈和回调。
  const gesture = useMouseGestures({
    settings: root.gestures ?? GESTURE_DEFAULT,
    backCount: backStack.length,
    forwardCount: forwardStack.length,
    onBack: goBack,
    onForward: goForward,
    onEmpty: (direction) =>
      showToast(direction === "back" ? "已经是最早的位置" : "已经是最新的位置"),
  });
  useEffect(() => {
    resetGestureRef.current = gesture.reset;
  }, [gesture.reset]);


  const canUp = scope.kind === "folder" && !!path && path !== base;

  const goUp = useCallback(() => {
    if (scope.kind !== "folder" || !path || path === scope.base) return;
    go({ scope, path: parentOf(path) });
  }, [go, scope, path]);

  const enterFolder = useCallback(
    (folderPath: string) => {
      // 搜索结果是跨分类的：进别的分类里的文件夹要连分类一起切过去，
      // 否则面包屑和「上一层」都会指错地方。
      if (scope.kind !== "folder" || !isInside(folderPath, scope.base)) {
        const owner = root.categories.find((category) => isInside(folderPath, category.path));
        if (owner) {
          go({ scope: { kind: "folder", base: owner.path, label: owner.name }, path: folderPath });
          return;
        }
        const pin = root.folders.find((folder) => isInside(folderPath, folder));
        if (pin) {
          go({
            scope: { kind: "folder", base: pin, label: folderLabel(pin), pinned: true },
            path: folderPath,
          });
          return;
        }
      }
      go({ scope, path: folderPath });
    },
    [go, scope, root.categories, root.folders],
  );

  /**
   * 切到某一组（分类 / 快速访问里的文件夹）。
   *
   * 这一组本来就开着：点它就是回到它的顶级。从别的组切过来：回到这一组
   * 上次待的那一层（进了子文件夹再切走、切回来，不用一层层点回去）。
   */
  const goGroup = useCallback(
    (scope: Scope, rootPath: string) => {
      const key = `${scope.kind === "folder" && scope.pinned ? "pin" : "cat"}:${rootPath}`;
      const remembered = activeIdRef.current === key ? "" : folderMemory.current[key] || "";
      go({
        scope,
        path: remembered && isInside(remembered, rootPath) ? remembered : rootPath,
      });
    },
    [go],
  );

  const openCategory = useCallback(
    (category: Category) => {
      goGroup(
        { kind: "folder", base: category.path, label: category.name },
        category.path,
      );
    },
    [goGroup],
  );

  const openAll = useCallback(() => go({ scope: { kind: "all" }, path: "" }), [go]);


  const openPinned = useCallback(
    (folder: string) => {
      goGroup(
        { kind: "folder", base: folder, label: folderLabel(folder), pinned: true },
        folder,
      );
    },
    [goGroup],
  );

  /** 侧边栏的「新建分类 / 重命名」都走这里。 */
  const commitSideInput = useCallback(async () => {
    const input = sideInput;
    if (!input) return;
    const value = input.value.trim();
    setSideInput(null);
    if (!value) return;
    try {
      if (input.kind === "new") {
        await invoke("launcher_create_dir", { parent: input.path, name: value });
      } else {
        await invoke("launcher_rename", { path: input.path, name: value });
      }
      refreshRef.current();
    } catch (error) {
      showToastRef.current(String(error));
    }
  }, [sideInput]);

  // 拖拽用的两份最新状态：当前在哪一项、某一项点下去做什么。
  useEffect(() => {
    activeIdRef.current =
      scope.kind === "all"
        ? "__all__"
        : scope.kind === "notes"
          ? "__notes__"
          : `${scope.pinned ? "pin" : "cat"}:${scope.base}`;
  }, [scope]);

  // 走到哪儿就记到那一组名下。
  useEffect(() => {
    if (scope.kind !== "folder" || !scope.base) return;
    const key = `${scope.pinned ? "pin" : "cat"}:${scope.base}`;
    folderMemory.current[key] = path || scope.base;
  }, [scope, path]);

  useEffect(() => {
    const map: Record<string, () => void> = { __all__: openAll };

    // 同一个文件夹可能既是分类又是快速访问：键得带来源，不然两边互相覆盖，
    // 拖拽时悬停到其中一个会切到另一个。
    for (const category of root.categories) {
      map[`cat:${category.path}`] = () => openCategory(category);
    }
    for (const folder of root.folders) {
      map[`pin:${folder}`] = () => openPinned(folder);
    }
    sidesRef.current = map;
  }, [root, openAll, openCategory, openPinned]);

  // ---------- 派生数据 ----------

  const crumbs = useMemo(() => {
    if (scope.kind !== "folder" || !path || !base) return [];
    const rest = path.slice(base.length).replace(/^[\\/]+/, "");
    if (!rest) return [];
    let acc = base;
    return rest
      .split(/[\\/]+/)
      .filter(Boolean)
      .map((name) => {
        acc = `${acc}\\${name}`;
        return { name, path: acc };
      });
  }, [scope, path, base]);

  // 一输入关键词就跨所有分类找：搜索框不属于某一个分类，只看眼前这一层太窄。
  // 当前目录的条目也并进来，在子文件夹 / 快速访问里搜东西时不会突然搜不到眼前这些。
  const searched = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (!needle) return null;
    const pool = new Map<string, LauncherItem>();
    for (const category of root.categories) {
      for (const item of allCache[category.path] ?? []) pool.set(item.path, item);
    }
    for (const item of items) pool.set(item.path, item);
    return [...pool.values()].filter((item) => item.name.toLowerCase().includes(needle));
  }, [query, root.categories, allCache, items]);

  const filtered = searched ?? items;

  const shown = useMemo(() => sortItems(filtered, sort, usage), [filtered, sort, usage]);
  const editingIsDir = editing
    ? shown.find((item) => item.path === editing.path)?.isDir
    : undefined;

  // 改名框出现时聚焦并选中主名（扩展名不选）。只在第一次真正拿到焦点时设置选区，
  // 之后的刷新、重渲染和延迟补焦都不能再动用户刚拖出来或输入后的光标。
  useEffect(() => {
    if (!editing?.path || editingIsDir === undefined) return;
    renameIsDirRef.current = editingIsDir;
    let alive = true;
    let timers: number[] = [];
    const stop = () => {
      timers.forEach((timer) => window.clearTimeout(timer));
      timers = [];
      window.removeEventListener("focus", onWindowFocus);
    };
    const attempt = (select: boolean) => {
      if (!alive) return true;
      const node = renameInputRef.current;
      if (!node) return false;
      const alreadyFocused = document.activeElement === node;
      if (!alreadyFocused) {
        node.focus({ preventScroll: true });
        if (document.activeElement !== node) return false;
      } else if (!select) {
        // 用户已经点进输入框并自己定位时，补焦流程只停手，不改选区。
        return true;
      }
      const selection = renameSelection(node.value, renameIsDirRef.current);
      node.setSelectionRange(selection.start, selection.end);
      return true;
    };
    const onWindowFocus = () => {
      if (attempt(false)) stop();
    };
    if (attempt(true)) return;
    window.addEventListener("focus", onWindowFocus);
    // 原生右键菜单关闭后窗口焦点可能稍后才回来；只在还没聚焦时重试，
    // 一旦输入框拿到焦点就立刻停止。
    timers = [60, 160, 320].map((delay) =>
      window.setTimeout(() => {
        if (attempt(false)) stop();
      }, delay),
    );
    return () => {
      alive = false;
      stop();
    };
  }, [editing?.path, editingIsDir, renameFocusTick]);

  // 搜索会换掉列表里看得见的条目：把已经不在结果里的选中项剔掉。否则接着按
  // Delete / Ctrl+C，会把屏幕上根本没显示的文件也一起带上。
  // 只在搜索词变化时收窄——后台重读列表时不能把用户的选中清掉。
  useEffect(() => {
    const visible = new Set(shown.map((item) => item.path));
    setPicked((previous) => {
      let dropped = false;
      const next = new Set<string>();
      for (const path of previous) {
        if (visible.has(path)) next.add(path);
        else dropped = true;
      }
      return dropped ? next : previous;
    });
  }, [query]);

  // ---------- 收藏：数据与操作 ----------

  const loadNotes = useCallback(async () => {
    const token = (notesToken.current += 1);
    setNotesLoading(true);
    try {
      const list = await invoke<NoteSummary[]>("notes_list");
      // 连着触发两次（拖完图片又收到 notes-changed）时只认最后一次。
      if (token !== notesToken.current) return;
      setNotes(list);
    } catch (error) {
      if (token === notesToken.current) showToast(String(error));
    } finally {
      if (token === notesToken.current) setNotesLoading(false);
    }
  }, [showToast]);

  // 进收藏、拖完图片、面板重新呼出都重读一遍：磁盘上的文件才是准的。
  // 侧边栏一直显示条数，所以不管当前看的是不是收藏都读：换过收藏目录之后
  // 那个数字也要跟着变。
  useEffect(() => {
    void loadNotes();
  }, [scope, loadNotes, loadTick]);

  useEffect(() => {
    const stop = listen("notes-changed", () => {
      void loadNotes();
      // 便签自己取消钉住、或者改名之后，图钉状态也要跟着对。
      void invoke<string[]>("notes_pinned")
        .then((ids) => setRoot((current) => ({ ...current, notesPinned: ids })))
        .catch(() => undefined);
    });
    return () => {
      void stop.then((unlisten) => unlisten());
    };
  }, [loadNotes]);

  // 卡片上的缩略图也走同一套图标缓存（`hbicon://`）：一条笔记最多显示三张。
  useEffect(() => {
    if (scope.kind !== "notes") return;
    const wanted: string[] = [];
    for (const note of notes) {
      for (const image of note.images.slice(0, 3)) {
        if (!(image.path in iconRef.current)) wanted.push(image.path);
      }
    }
    // 编辑器里会显示这条笔记的全部图片：只预取前三张的话，第四张起永远是占位符。
    if (draft?.id) {
      const editing = notes.find((note) => note.id === draft.id);
      for (const image of editing?.images ?? []) {
        if (!(image.path in iconRef.current)) wanted.push(image.path);
      }
    }
    if (wanted.length) fillIcons(wanted);
  }, [scope, notes, draft, fillIcons]);

  // 拖放回调在挂载时注册：这里把「现在是不是收藏视图」和「把图放进收藏」塞进去。
  useEffect(() => {
    noteHoverRef.current = (x, y) => {
      if (scope.kind !== "notes") return false;
      if (draft) {
        // 编辑器遮罩盖在卡片上面，这里没有可高亮的卡片。
        setNoteDrop((previous) => (previous === null ? previous : null));
        return true;
      }
      const card = document
        .elementFromPoint(x, y)
        ?.closest<HTMLElement>("[data-note-id]");
      const id = card?.dataset.noteId ?? null;
      setNoteDrop((previous) => (previous === id ? previous : id));
      return true;
    };
    noteDropRef.current = (x, y, paths) => {
      if (scope.kind !== "notes") return false;
      // 编辑器开着时一律追加到正在编辑的这条；新建还没保存的笔记就先把它
      // 建出来，免得图片落到一条另外新建的空笔记上。
      if (draft) {
        const generation = draftGeneration.current;
        pendingImages.current++;
        void appendImages(paths, () => noteBodyRef.current)
          .then((next) => {
            if (generation !== draftGeneration.current) return;
            noteBodyRef.current = next;
            noteBody.set(next);
          })
          .catch((error) => showToastRef.current(String(error)))
          .finally(() => { pendingImages.current--; });
        return true;
      }
      const card = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-note-id]");
      const noteId = card?.dataset.noteId || null;
      void invoke<ImportOutcome>("notes_import_images", { noteId, paths })
        .then((outcome) => {
          setNotes((previous) => [
            outcome.note,
            ...previous.filter((note) => note.id !== outcome.note.id),
          ]);
          if (outcome.imported === 0) {
            showToastRef.current("只能放图片：png / jpg / gif / webp / bmp / svg");
          } else {
            showToastRef.current(
              outcome.skipped
                ? `已保存 ${outcome.imported} 张图片，忽略 ${outcome.skipped} 个非图片文件`
                : `已保存 ${outcome.imported} 张图片`,
            );
          }
        })
        .catch((error) => showToastRef.current(String(error)));
      return true;
    };
  }, [scope, draft, noteBody.set]);

  const openNotes = useCallback(() => go({ scope: { kind: "notes" }, path: "" }), [go]);

  const openNotesFolder = useCallback(() => {
    void invoke("notes_open_folder").catch((error) => showToast(String(error)));
  }, [showToast]);

  const newNote = useCallback(() => {
    setConfirmDelete(null);
    draftGeneration.current += 1;
    draftOpenedAt.current = Date.now();
    noteBody.reset("");
    noteBodyRef.current = "";
    noteSaveIdRef.current = null;
    noteSavedRef.current = { title: "", body: "" };
    setNoteSave("saved");
    setDraft({ id: null, title: "" });
  }, [noteBody.reset]);

  const editNote = useCallback(
    async (note: NoteSummary) => {
      setConfirmDelete(null);
      try {
        const file = await invoke<NoteFile>("notes_read", { id: note.id });
        draftGeneration.current += 1;
        draftOpenedAt.current = Date.now();
        noteBody.reset(file.body);
        noteBodyRef.current = file.body;
        noteSaveIdRef.current = file.id;
        noteSavedRef.current = { title: file.title, body: file.body };
        setNoteSave("saved");
        setDraft({ id: file.id, title: file.title });
      } catch (error) {
        showToast(String(error));
      }
    },
    [noteBody.reset, showToast],
  );

  /**
   * 自动保存：没有保存按钮，正文和标题停下来就写盘。
   *
   * 排成一条链：连着改了好几处时，后写出的正文一定不会比先写出的旧。
   * 新建的笔记在第一次真正有内容时才落盘——打开又关掉的空编辑器不该
   * 在收藏里留下一个「未命名便签」。
   */
  const persistDraft = useCallback(() => {
    const current = draftRef.current;
    if (!current) return Promise.resolve();
    const body = noteBodyRef.current;
    const typed = current.title;
    if (!noteSaveIdRef.current && !typed.trim() && !body) {
      return Promise.resolve();
    }
    const title = typed.trim() || "未命名便签";
    setNoteSave("saving");
    // 入队时记下这是哪一份草稿：排队期间的保存可能已经换人了。
    const generation = draftGeneration.current;
    const run = async () => {
      if (draftGeneration.current !== generation) {
        // 已经切到别的草稿 / 关掉了编辑器：这条内容属于上一份，丢掉，
        // 否则会拿新草稿的 id 写旧正文（数据损坏）。
        return;
      }
      if (noteSaveIdRef.current && title === noteSavedRef.current.title && body === noteSavedRef.current.body) {
        setNoteSave("saved");
        return;
      }
      try {
        let id = noteSaveIdRef.current;
        if (!id) {
          const created = await invoke<NoteSummary>("notes_create", { title });
          id = created.id;
          noteSaveIdRef.current = id;
          setDraft((open) => (open && open.id === null ? { ...open, id } : open));
        }
        const previousId = id;
        const saved = await invoke<NoteSummary>("notes_save", {
          id: previousId,
          expectedBody: noteSavedRef.current.body,
          title,
          body,
        });
        if (saved.id !== previousId) {
          noteSaveIdRef.current = saved.id;
          setDraft((open) =>
            open && open.id === previousId ? { ...open, id: saved.id } : open,
          );
          // 改名会换 id：图钉状态跟着换，不然面板上的「已钉」就丢了。
          setRoot((current) =>
            current.notesPinned.includes(previousId)
              ? {
                  ...current,
                  notesPinned: current.notesPinned.map((entry) =>
                    entry === previousId ? saved.id : entry,
                  ),
                }
              : current,
          );
        }
        noteSavedRef.current = { title, body };
        setNotes((previous) => [
          saved,
          ...previous.filter((note) => note.id !== saved.id && note.id !== id),
        ]);
        setNoteSave("saved");
      } catch (error) {
        setNoteSave("error");
        showToastRef.current(String(error));
      }
    };
    noteSaveChain.current = noteSaveChain.current.then(run, run);
    return noteSaveChain.current;
  }, []);

  // 最后一次写入成功后才释放草稿。排队期间继续编辑，或磁盘冲突时保留编辑器。
  const flushDraft = useCallback(async () => {
    const generation = draftGeneration.current;
    if (pendingImages.current) {
      showToastRef.current("图片仍在导入，请稍后再关闭");
      return false;
    }
    await persistDraft();
    const current = draftRef.current;
    if (generation !== draftGeneration.current || pendingImages.current) return false;
    if (!current) return true;
    const title = current.title.trim() || "未命名便签";
    const empty = !noteSaveIdRef.current && !current.title.trim() && !noteBodyRef.current;
    return empty || (title === noteSavedRef.current.title && noteBodyRef.current === noteSavedRef.current.body);
  }, [persistDraft]);

  useBeforeQuit(flushDraft);
  const closeDraft = useCallback(async () => {
    if (!(await flushDraft())) return;
    draftGeneration.current += 1;
    setDraft(null);
  }, [flushDraft]);

  // 自动保存：停手 500ms 写一次；空的新笔记不落盘。
  useEffect(() => {
    if (!draft) return;
    if (!draft.id && !draft.title.trim() && !noteBody.value) return;
    const timer = window.setTimeout(() => {
      void persistDraft();
    }, 500);
    return () => window.clearTimeout(timer);
  }, [draft, noteBody.value, persistDraft]);

  /** 图钉：在桌面上开一个始终置顶的便签窗口（再点一次收回）。 */
  const togglePin = useCallback(
    (note: NoteSummary) => {
      const pinned = root.notesPinned.includes(note.id);
      if (pinned) {
        void invoke("notes_unpin", { id: note.id })
          .catch((error) => showToast(String(error)));
        return;
      }
      void invoke("notes_pin", { id: note.id })
        .then(() => {
          setRoot((current) => ({
            ...current,
            notesPinned: [...current.notesPinned, note.id],
          }));
          showToast("便签已钉到桌面");
        })
        .catch((error) => showToast(String(error)));
    },
    [root.notesPinned, showToast],
  );

  const sendNote = useCallback(
    (note: NoteSummary) => {
      if (sendingNote) return;
      setSendingNote(note.id);
      // 成功后面板会收起、字直接打进原来的窗口，这里不用再提示；
      // 失败时面板已经被叫回来，报清楚原因就行。
      void invoke("notes_send", { id: note.id, sendEnter: root.notesSendEnter })
        .catch((error) => showToast(String(error)))
        .finally(() => setSendingNote(null));
    },
    [root.notesSendEnter, sendingNote, showToast],
  );

  const copyNoteText = useCallback(
    (note: NoteSummary) => {
      // 有的环境里模拟按键送不进去，复制出来手动粘一下就行。
      void invoke("notes_copy_text", { id: note.id })
        .then(() => showToast("已复制到剪贴板"))
        .catch((error) => showToast(String(error)));
    },
    [showToast],
  );

  const copyNoteImages = useCallback(
    (note: NoteSummary) => {
      void invoke<number>("notes_copy_images", { id: note.id })
        .then((count) => showToast(`已复制 ${count} 张图片`))
        .catch((error) => showToast(String(error)));
    },
    [showToast],
  );

  const deleteNote = useCallback(
    (note: NoteSummary) => {
      if (confirmDelete !== note.id) {
        setConfirmDelete(note.id);
        window.setTimeout(() => {
          setConfirmDelete((current) => (current === note.id ? null : current));
        }, 2600);
        return;
      }
      setConfirmDelete(null);
      void invoke("notes_delete", { id: note.id })
        .then(() => {
          setNotes((previous) => previous.filter((entry) => entry.id !== note.id));
          setRoot((current) => ({
            ...current,
            notesPinned: current.notesPinned.filter((entry) => entry !== note.id),
          }));
        })
        .catch((error) => showToast(String(error)));
    },
    [confirmDelete, showToast],
  );

  // 收藏视图按标题 / 正文预览 / 图片名过滤（搜索框和文件区共用一个）。
  const shownNotes = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (!needle) return notes;
    return notes.filter(
      (note) =>
        note.title.toLowerCase().includes(needle) ||
        note.preview.toLowerCase().includes(needle) ||
        note.images.some((image) => image.name.toLowerCase().includes(needle)),
    );
  }, [notes, query]);

  /** 编辑器里展示的图片：跟着列表走，拖进来追加后立刻能看到。 */
  const editingImages = useMemo(
    () => (draft?.id ? notes.find((note) => note.id === draft.id)?.images ?? [] : []),
    [draft, notes],
  );

  // 缩放后的基准尺寸：格子、行、间距、内边距都按同一系数走，和 CSS 里的
  // `calc(... * var(--zoom))` 对得上。格子的高取整，免得名字最后一行被半像素裁掉。
  const metrics = useMemo(() => {
    const factor = zoom / 100;
    return {
      factor,
      cellW: GRID_CELL_W * factor,
      tileH: Math.ceil(GRID_TILE_H * factor),
      gridGap: GRID_GAP * factor,
      gridPad: GRID_PAD * factor,
      rowH: Math.ceil(LIST_ROW_H * factor),
      listGap: LIST_GAP * factor,
      listPad: LIST_PAD * factor,
    };
  }, [zoom]);

  // 虚拟滚动的几何：列数、行高、总高度、当前要渲染的区间。
  const layout = useMemo(() => {
    const width = Math.max(0, viewport.width);
    const height = Math.max(0, viewport.height);
    if (view === "grid") {
      const inner = Math.max(width - metrics.gridPad * 2, metrics.cellW);
      const cols = Math.max(1, Math.floor((inner + metrics.gridGap) / (metrics.cellW + metrics.gridGap)));
      const pitch = metrics.tileH + metrics.gridGap;
      const rows = Math.ceil(shown.length / cols);
      const total = metrics.gridPad * 2 + Math.max(0, rows * pitch - metrics.gridGap);
      // 上下各多渲染两行，滚动时不会出现空白。
      const first = Math.max(0, Math.floor((viewport.scrollTop - metrics.gridPad) / pitch) - 2);
      const last = Math.min(
        rows,
        Math.ceil((viewport.scrollTop + height - metrics.gridPad) / pitch) + 2,
      );
      return {
        start: first * cols,
        end: Math.min(shown.length, Math.max(last, first + 1) * cols),
        total,
        topOf: (index: number) => metrics.gridPad + Math.floor(index / cols) * pitch,
        leftOf: (index: number) =>
          metrics.gridPad + (index % cols) * (metrics.cellW + metrics.gridGap),
        itemHeight: metrics.tileH,
        pad: metrics.gridPad,
        cols,
        pitch,
      };
    }
    const pitch = metrics.rowH + metrics.listGap;
    const rows = shown.length;
    const total = metrics.listPad * 2 + Math.max(0, rows * pitch - metrics.listGap);
    const first = Math.max(0, Math.floor((viewport.scrollTop - metrics.listPad) / pitch) - 3);
    const last = Math.min(
      rows,
      Math.ceil((viewport.scrollTop + height - metrics.listPad) / pitch) + 3,
    );
    return {
      start: first,
      end: Math.min(rows, Math.max(last, first + 1)),
      total,
      topOf: (index: number) => metrics.listPad + index * pitch,
      leftOf: () => metrics.listPad,
      itemHeight: metrics.rowH,
      pad: metrics.listPad,
      cols: 1,
      pitch,
    };
  }, [view, viewport.width, viewport.height, viewport.scrollTop, shown.length, metrics]);

  // Alt+滚轮缩放。原生 wheel 监听只装一次（容器节点不变），几何和缩放经 ref 读最新值。
  // React 的 onWheel 是被动的，preventDefault 不生效，压不住页面缩放/滚动。
  const layoutRef = useRef(layout);
  useLayoutEffect(() => {
    layoutRef.current = layout;
  });
  /** 缩放前光标压着的那一项（项内纵向比例 + 视口内的 y），缩放后把它留在原处。 */
  const pendingAnchor = useRef<{ index: number; fraction: number; y: number } | null>(null);

  useEffect(() => {
    const element = gridRef.current;
    if (!element) return;
    const onWheel = (event: WheelEvent) => {
      if (!event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
      if (!event.deltaY) return;
      const current = zoomRef.current;
      const next = stepZoom(current, event.deltaY < 0 ? 1 : -1);
      // 已经到头（默认大小 / 最大）就不拦：让滚轮照常滚列表。
      if (next === current) return;
      event.preventDefault();
      const rect = element.getBoundingClientRect();
      const y = event.clientY - rect.top;
      const tile = document
        .elementFromPoint(event.clientX, event.clientY)
        ?.closest<HTMLElement>("[data-index]");
      let index = -1;
      let fraction = 0.5;
      if (tile && element.contains(tile)) {
        index = Number(tile.dataset.index);
        const box = tile.getBoundingClientRect();
        fraction = Math.min(1, Math.max(0, (event.clientY - box.top) / Math.max(1, box.height)));
      } else {
        // 指在格子之间的空隙 / 空白处：按当前几何反算落在第几行。
        const geometry = layoutRef.current;
        const row = Math.floor((y + element.scrollTop - geometry.pad) / geometry.pitch);
        const last = shownRef.current.length - 1;
        if (row >= 0 && last >= 0) {
          index = Math.min(last, row * geometry.cols);
          fraction = 0.5;
        }
      }
      pendingAnchor.current = index >= 0 ? { index, fraction, y } : null;
      setZoom(next);
    };
    element.addEventListener("wheel", onWheel, { passive: false });
    return () => element.removeEventListener("wheel", onWheel);
  }, [setZoom]);

  // 缩放后按新几何把锚定的那一项挪回光标下；列数变了只保证纵向。
  useLayoutEffect(() => {
    const element = gridRef.current;
    const anchor = pendingAnchor.current;
    if (!element || !anchor) return;
    pendingAnchor.current = null;
    const index = Math.min(anchor.index, Math.max(0, shownRef.current.length - 1));
    const target = layout.topOf(index) + anchor.fraction * layout.itemHeight - anchor.y;
    const max = Math.max(0, layout.total - element.clientHeight);
    element.scrollTop = Math.min(max, Math.max(0, target));
  }, [zoom, layout]);

  // 内容变短（缩放 / 换目录）时别让 scrollTop 留在界外。
  useLayoutEffect(() => {
    const element = gridRef.current;
    if (!element) return;
    const max = Math.max(0, layout.total - element.clientHeight);
    if (element.scrollTop > max) element.scrollTop = max;
  }, [layout.total]);

  useEffect(() => {
    if (selected >= shown.length) setSelected(Math.max(shown.length - 1, -1));
  }, [shown.length, selected]);

  // 键盘移动后把选中项滚进视野。虚拟滚动下目标节点可能还没渲染，
  // 只能按几何位置算，`scrollIntoView` 靠不住。
  // 只在「选中项变了」时滚：否则用户自己往下滚，这里会把视图硬拽回选中项。
  const revealed = useRef(-1);
  useEffect(() => {
    if (selected < 0 || selected === revealed.current) return;
    revealed.current = selected;
    const element = gridRef.current;
    if (!element) return;
    const top = layout.topOf(selected);
    const bottom = top + layout.itemHeight;
    if (top - layout.pad < element.scrollTop) {
      element.scrollTop = Math.max(0, top - layout.pad);
    } else if (bottom + layout.pad > element.scrollTop + element.clientHeight) {
      element.scrollTop = bottom + layout.pad - element.clientHeight;
    }
  }, [selected, layout]);

  // 图标只取屏幕上看得见的那些，再往后多要一截：滚动的时候不用等。
  useEffect(() => {
    // 可见的只按「可见请求」去重：预取排着队的，滚到眼前要再要一次，
    // 后端会把它们从预取队挪到可见队。
    const pickVisible = (paths: string[]) =>
      paths.filter((path) => !(path in iconRef.current) && !pendingIcons.current.has(path));
    const known = (path: string) => path in iconRef.current || pendingIcons.current.has(path);
    const visible = pickVisible(shown.slice(layout.start, layout.end).map((item) => item.path));
    const ahead = shown
      .slice(layout.end, Math.min(shown.length, layout.end + ICON_LOOKAHEAD))
      .map((item) => item.path)
      .filter((path) => !known(path) && !pendingAhead.current.has(path));
    if (visible.length || ahead.length) fillIcons(visible, ahead);
  }, [shown, layout.start, layout.end, fillIcons]);

  // 换目录、换排序、切列表/网格：新内容淡入 + 轻轻上移一点。虚拟滚动的容器
  // 始终是同一个节点，所以手动摘掉再挂上这个类，动画才会重播。
  useEffect(() => {
    const element = gridRef.current;
    if (!element) return;
    element.classList.remove("view-in");
    const frame = requestAnimationFrame(() => element.classList.add("view-in"));
    return () => cancelAnimationFrame(frame);
  }, [scope, path, sort, view, loadTick]);

  // ---------- 操作 ----------

  const refreshAll = useCallback(async () => {
    // 列表交给上面那个读取 effect 重读：这里再整体 setItems 一次，会和它
    // 正在跑的分页流前后脚各写一遍，同一批文件并成双份（松手后闪一下
    // 「变多了」再回落，就是拖放后那个残影）。
    await reload(true);
    setLoadTick((tick) => tick + 1);
  }, [reload]);

  const [warmTick, setWarmTick] = useState(0);

  const warmPreview = useCallback(async () => {
    // 缩小时一屏装得下更多项：拖拽预览用的预热也要跟着多备一些。
    const warmCount = Math.min(160, Math.ceil(PREVIEW_WARM * (100 / zoom) ** 2));
    const folders: string[] = [];
    for (const category of root.categories) folders.push(category.path);
    for (const folder of root.folders) folders.push(folder);
    const done = new Set<string>();
    const wanted: string[] = [];
    for (const folder of folders) {
      if (!folder || done.has(folder)) continue;
      done.add(folder);
      let list = allCache[folder];
      if (!list) {
        try {
          list = await invoke<LauncherItem[]>("launcher_items", {
            path: folder,
            withIcons: false,
          });
        } catch {
          continue;
        }
        const loaded = list;
        setAllCache((previous) =>
          previous[folder] ? previous : { ...previous, [folder]: loaded },
        );
      }
      // 拖过去看到的就是头一屏，按当前排序取前几十个。
      for (const item of sortItems(list, sort, usage).slice(0, warmCount)) {
        if (warmPaths.current.has(item.path)) continue;
        warmPaths.current.add(item.path);
        wanted.push(item.path);
        warmIcon(item.path, iconRef.current[item.path] ?? null);
      }
    }
    // 没抽过的交给后端的预取队列（排在可见区后面）。
    if (wanted.length) fillIcons([], wanted);
  }, [root, allCache, sort, usage, zoom, fillIcons, warmIcon]);

  useEffect(() => {
    // 呼出后稍等一下再备：眼前这一屏排在队首，预取本来就排后面。
    const timer = window.setTimeout(() => void warmPreview(), 400);
    return () => window.clearTimeout(timer);
  }, [warmPreview, warmTick]);

  // 使用频率：每次呼出都重新拿一遍——刚打开过的文件次数变了，排序要跟上。
  useEffect(() => {
    const load = () => {
      void invoke<Record<string, number>>("launcher_usage")
        .then(setUsage)
        .catch(() => {});
    };
    load();
    const stop = listen("launcher-shown", load);
    return () => {
      void stop.then((unlisten) => unlisten());
    };
  }, []);

  // 每次呼出都重排一次：上次之后新加进这些文件夹的东西也要备上。
  useEffect(() => {
    const stop = listen("launcher-shown", () => setWarmTick((tick) => tick + 1));
    return () => {
      void stop.then((unlisten) => unlisten());
    };
  }, []);

  useEffect(() => {
    shownRef.current = shown;
  }, [shown]);
  useEffect(() => {
    refreshRef.current = () => void refreshAll();
  }, [refreshAll]);
  useEffect(() => {
    showToastRef.current = showToast;
  }, [showToast]);
  const commitRename = useCallback(
    async (item: LauncherItem) => {
      if (renameBusyRef.current || editing?.path !== item.path) return;
      const draft = cleanRenameDraft(renameInputRef.current?.value ?? editing.name);
      if (!draft || draft === item.name) {
        editingPathRef.current = null;
        skipCommit.current = true;
        setEditing(null);
        requestAnimationFrame(() => inputRef.current?.focus());
        return;
      }
      renameBusyRef.current = true;
      composingRef.current = false;
      skipCommit.current = true;
      setRenaming(true);
      try {
        await invoke("launcher_rename", { path: item.path, name: draft });
        if (editingPathRef.current === item.path) {
          editingPathRef.current = null;
          skipCommit.current = true;
          setEditing(null);
          requestAnimationFrame(() => inputRef.current?.focus());
        }
        // 名字变了，选中集合里还是旧路径：留着的话下一次 Delete / 复制会落空。
        setPicked((previous) => {
          if (!previous.has(item.path)) return previous;
          const next = new Set(previous);
          next.delete(item.path);
          return next;
        });
      } catch (error) {
        if (!editingPathRef.current || editingPathRef.current === item.path) {
          skipCommit.current = false;
          composingRef.current = false;
          editingPathRef.current = item.path;
          setEditing((current) => current ?? { path: item.path, name: draft });
          setRenameFocusTick((tick) => tick + 1);
        }
        showToast(String(error));
      } finally {
        renameBusyRef.current = false;
        setRenaming(false);
        void refreshAll();
      }
    },
    [editing, refreshAll, showToast],
  );

  const cancelRename = useCallback(() => {
    if (renameBusyRef.current) return;
    editingPathRef.current = null;
    composingRef.current = false;
    skipCommit.current = true;
    setEditing(null);
    requestAnimationFrame(() => inputRef.current?.focus());
  }, []);

  const openSettings = useCallback(async (tab: "items" | "folders") => {
    await invoke("open_settings", { page: "launcher", tab });
    await invoke("dismiss_launcher");
  }, []);

  const openItem = useCallback((item: LauncherItem) => {
    void invoke("launcher_open", { path: item.path })
      .then(() => invoke("dismiss_launcher"))
      .catch((error) => showToast(String(error)));
  }, []);

  const startDrag = (
    paths: string[],
    event: React.PointerEvent,
    onPlainClick?: () => void,
  ) => {
    if (event.button !== 0 || paths.length === 0) return;
    const startX = event.clientX;
    const startY = event.clientY;
    let started = false;

    const stop = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
    };
    // 没拖起来就是一次普通点击：多选里点中已选中的一项，松手后收成只选它
    // （和资源管理器一致）；真拖起来了就保留整组，不能在这里改选中集合。
    const finish = () => {
      if (!started) onPlainClick?.();
      stop();
    };
    const move = (next: PointerEvent) => {
      if (started) return;
      // 左键已经松开（比如 pointerup 丢在了窗口外）：这次拖拽作废，
      // 不然监听会一直挂着，下一次鼠标移动就会用旧路径发起幽灵拖拽。
      if ((next.buttons & 1) === 0) {
        stop();
        return;
      }
      if (Math.abs(next.clientX - startX) + Math.abs(next.clientY - startY) < 5) return;
      started = true;
      stop();
      // 从这一刻到 DoDragDrop 返回，主线程被它占着：这期间别发读目录的命令。
      dragActiveRef.current = true;
      inputEditingRef.current = false;
      dragSeenAt.current = Date.now();
      void invoke("launcher_begin_drag", { paths })
        .catch((error) => showToast(String(error)))
        .finally(() => {
          // 拖拽真正结束了（不论在哪儿松手）。以前这个状态只由坐标事件置位，
          // 拖到面板外松手收不到坐标，它会一直挂着，接下来的重读就一直往后推。
          dragActiveRef.current = false;
          // 拖到面板外松手（移进资源管理器 / 桌面）不会有拖放回调，
          // 列表还停在拖之前；补一次重读。落在面板里的拖放自己会刷新。
          if (Date.now() - lastDropRef.current.at > 800) refreshRef.current();
        });
    };

    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
  };

  const beginMarquee = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    // 格子和按钮都不该开始框选：按钮上的点击会被指针捕获吞掉。
    // 按住 Alt 是例外：在格子/行上直接拉框（否则列表模式几乎没有空白可下手）。
    if (
      !event.altKey &&
      (event.target as HTMLElement).closest("[data-index], button, input, select, textarea")
    ) {
      return;
    }
    const grid = gridRef.current;
    if (!grid) return;
    const rect = grid.getBoundingClientRect();
    const x = event.clientX - rect.left + grid.scrollLeft;
    const y = event.clientY - rect.top + grid.scrollTop;
    marqueeRef.current = { x, y, base: event.ctrlKey ? new Set(picked) : new Set() };
    if (!event.ctrlKey) setPicked(new Set());
    setMarquee({ left: x, top: y, width: 0, height: 0 });
    grid.setPointerCapture(event.pointerId);
  };

  const moveMarquee = (event: React.PointerEvent<HTMLDivElement>) => {
    const start = marqueeRef.current;
    const grid = gridRef.current;
    if (!start || !grid) return;
    const rect = grid.getBoundingClientRect();
    const x = event.clientX - rect.left + grid.scrollLeft;
    const y = event.clientY - rect.top + grid.scrollTop;
    const box = {
      left: Math.min(start.x, x),
      top: Math.min(start.y, y),
      width: Math.abs(x - start.x),
      height: Math.abs(y - start.y),
    };
    setMarquee(box);
    const next = new Set(start.base);
    grid.querySelectorAll<HTMLElement>("[data-index]").forEach((node) => {
      const r = node.getBoundingClientRect();
      const left = r.left - rect.left + grid.scrollLeft;
      const top = r.top - rect.top + grid.scrollTop;
      const hit =
        left < box.left + box.width &&
        left + r.width > box.left &&
        top < box.top + box.height &&
        top + r.height > box.top;
      if (!hit) return;
      const item = shown[Number(node.dataset.index)];
      if (item) next.add(item.path);
    });
    setPicked(next);
  };

  const endMarquee = () => {
    if (!marqueeRef.current) return;
    marqueeRef.current = null;
    setMarquee(null);
    // 框选之后焦点会掉到 body 上，键盘快捷键就没人接了。
    requestAnimationFrame(() => inputRef.current?.focus());
  };

  // 删 / 粘贴 / 撤销之后：选中的路径多半已经不在了，先清掉——不然接着按
  // Delete 会拿旧路径去删，弹一句「文件已经不在了」。刷新用 refreshAll：
  // 钉住的「快速访问」文件夹不在分类里，普通 reload 不会重读它们。
  const afterFileChange = useCallback(() => {
    setPicked(new Set());
    setSelected(-1);
    anchor.current = -1;
    void refreshAll();
  }, [refreshAll]);

  const onInputKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    // 拼音还没上屏时的回车 / 方向键是输入法的，不是我们的。
    if (event.nativeEvent.isComposing) return;
    if (scope.kind === "notes") return;
    if (fileShortcuts(event)) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      inputEditingRef.current = false;
      setSelected((current) =>
        current < 0 ? 0 : Math.min(current + 1, Math.max(shown.length - 1, 0)),
      );
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      inputEditingRef.current = false;
      setSelected((current) => (current <= 0 ? 0 : current - 1));
    } else if (event.key === "Enter") {
      event.preventDefault();
      const item = shown[selected >= 0 ? selected : 0];
      if (!item) return;
      if (item.isDir) enterFolder(item.path);
      else openItem(item);
    } else if (event.key === "Backspace" && !query) {
      event.preventDefault();
      goUp();
    }
  };

  /** Esc 的唯一处理点：改名输入框会 stopPropagation，走到这里的一定不是改名。 */
  // 删除 / 复制 / 剪切 / 粘贴：根节点和搜索框都要能用。
  const fileShortcuts = (event: React.KeyboardEvent): boolean => {
    // 收藏视图不操作文件：Delete / Ctrl+V / Ctrl+Z 都不该落到文件逻辑上。
    if (scope.kind === "notes") return false;
    const target = event.target as HTMLElement;
    // 在输入框里打字时，Delete / Ctrl+C / Ctrl+X / Ctrl+Z 归文字。
    // 搜索框是个例外：焦点一直停在它上面是为了随时能打字，只有真的在编辑
    // 搜索词时才让键归文字；点过条目、按方向键选文件之后要作用在文件上。
    const editing =
      target.tagName === "TEXTAREA" ||
      target.isContentEditable ||
      (target.tagName === "INPUT" &&
        (target !== inputRef.current || inputEditingRef.current));
    const ctrl = event.ctrlKey || event.metaKey;
    const key = event.key.toLowerCase();
    // 一次按键只能执行一次：这里 stopPropagation，根的 keydown 和 document 上的
    // Ctrl+Z 就不会再把同一个动作跑一遍（以前 Delete / Ctrl+V / Ctrl+Z 会做两次，
    // 第二次找不到源文件就弹「文件已经不在了」）。
    const take = () => {
      event.preventDefault();
      event.stopPropagation();
    };
    if (event.key === "Delete" && picked.size > 0 && !editing) {
      take();
      void invoke<number>("launcher_trash", { paths: [...picked] })
        .then(() => {
          afterFileChange();
          // 回收站操作可能把前台抢走；马上按 Ctrl+Z 得还能落在面板上。
          void invoke("launcher_refocus").catch(() => {});
        })
        .catch((error) => showToastRef.current(String(error)));
      return true;
    }
    if (ctrl && (key === "c" || key === "x") && picked.size > 0 && !editing) {
      take();
      void invoke("launcher_clipboard_copy", { paths: [...picked], cut: key === "x" }).catch(
        (error) => showToastRef.current(String(error)),
      );
      return true;
    }
    // Ctrl+Z：撤销上一步（删进回收站 / 重命名 / 移动 / 新建文件夹）
    if (ctrl && key === "z" && !editing) {
      take();
      void invoke<string>("launcher_undo")
        .then((message) => {
          afterFileChange();
          void invoke("launcher_refocus").catch(() => {});
          showToastRef.current(message);
        })
        .catch((error) => showToastRef.current(String(error)));
      return true;
    }

    // 和上面几个键一样：在输入框里 Ctrl+V 是粘文字，不是粘文件。
    if (ctrl && key === "v" && !editing) {
      const dir = currentDir || root.root;
      if (!dir) return false;
      take();
      void invoke<number>("launcher_paste", { dest: dir })
        .then(() => afterFileChange())
        .catch((error) => showToastRef.current(String(error)));
      return true;
    }
    return false;
  };

  // Ctrl+Z 用 document 级监听兜底：焦点落在没有自己的按键处理的地方时也能撤销。
  // 输入框里除外——那里 Ctrl+Z 该撤销打的字，不是撤销文件操作。
  useEffect(() => {
    if (scope.kind === "notes") return;
    const onKey = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== "z") return;
      if (event.defaultPrevented) return;
      const target = event.target as HTMLElement | null;
      if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA")) return;
      event.preventDefault();
      void invoke<string>("launcher_undo")
        .then((message) => {
          afterFileChange();
          void invoke("launcher_refocus").catch(() => {});
          showToastRef.current(message);
        })
        .catch((error) => showToastRef.current(String(error)));
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [afterFileChange, scope.kind]);

  // 主题跟随设置（不只是系统）：面板要跟设置窗口、桌面格子一致
  useEffect(() => watchTheme(), []);

  // 侧边栏是「悬停即切换」，但鼠标划过整列时会一路触发，
  // 列表跟着重排，看起来就是分类和常用文件夹来回亮、来回跳。
  // 高亮由 CSS :hover 立刻响应，这里只控制"切换内容"的时机。
  const hoverTimer = useRef<number | null>(null);
  const hoverOpen = (action: () => void) => {
    if (hoverTimer.current !== null) window.clearTimeout(hoverTimer.current);
    hoverTimer.current = window.setTimeout(() => {
      hoverTimer.current = null;
      action();
    }, 25);
  };
  const hoverCancel = () => {
    if (hoverTimer.current !== null) {
      window.clearTimeout(hoverTimer.current);
      hoverTimer.current = null;
    }
  };

  const onRootKeyDown = (event: React.KeyboardEvent) => {
    // 输入法组字中的按键交给输入法，别拿它去关面板 / 退层。
    if (isImeKey(composingRef.current, event.nativeEvent)) return;
    // 删除 / 复制 / 剪切 / 粘贴都在这里统一处理；根节点自己不再各写一份，
    // 否则同一次按键会走两遍。
    if (fileShortcuts(event)) return;
    const target = event.target as HTMLElement;
    // 输入框里的 Ctrl+A 应该选中文字本身，而不是全选文件（改名、搜索、收藏编辑器）。
    const typing =
      target.tagName === "TEXTAREA" || target.tagName === "INPUT" || target.isContentEditable;
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a" && !typing) {
      event.preventDefault();
      setPicked(new Set(shown.map((item) => item.path)));
      return;
    }

    // 退层交给 Backspace（搜索框里也是它），Esc 只负责取消和关闭：
    // 呼出式面板按 Esc 就该关掉，这是大多数人的肌肉记忆。
    if (event.key === "Backspace" && !typing) {
      if (scope.kind === "folder" && path && path !== base) {
        event.preventDefault();
        goUp();
      }
      return;
    }

    if (event.key !== "Escape") return;
    event.preventDefault();
    // 先取消多选，再清搜索词，最后才关面板。
    if (picked.size > 0) {
      setPicked(new Set());
      return;
    }
    if (query) {
      setQuery("");
      return;
    }
    void invoke("dismiss_launcher");
  };

  const hasRoot = root.root.trim().length > 0;
  // 同一个路径可能既是分类又是常用文件夹，id 要带来源，否则两个一起亮。
  const activeId =
    scope.kind === "all"
      ? "__all__"
      : scope.kind === "notes"
        ? "__notes__"
        : `${scope.pinned ? "pin" : "cat"}:${scope.base}`;
  const baseLabel =
    scope.kind === "all" ? "全部" : scope.kind === "notes" ? "便签" : scope.label;

  // 侧边栏的选中高亮是一块会滑动的形状：切换分类时从上一行滑到下一行，
  // 而不是两行各自闪一下底色。位置在绘制前算好，避免先闪在顶上。
  const sidebarRef = useRef<HTMLElement | null>(null);
  const sideHlRef = useRef<HTMLElement | null>(null);
  const sideHlPlaced = useRef(false);
  const sideHlTop = useRef<number | null>(null);
  const sideHlAt = useRef(0);
  useLayoutEffect(() => {
    const rail = sidebarRef.current;
    const pill = sideHlRef.current;
    if (!rail || !pill) return;
    const active = rail.querySelector<HTMLElement>(".side-item.active");
    if (!active) {
      pill.style.opacity = "0";
      return;
    }
    pill.style.opacity = "1";
    const top = active.offsetTop;
    const previous = sideHlTop.current;
    const now = performance.now();
    // 一下跳了好几行、或者连着切（鼠标快速划过整列）：直接换位置，别滑。
    // 滑块是追着跑的，240ms 的滑动在快速扫动时只会拖在后面显得慢。
    const jumped = previous !== null && Math.abs(top - previous) > active.offsetHeight * 1.5;
    const rapid = previous !== null && previous !== top && now - sideHlAt.current < 260;
    if (previous !== top) {
      sideHlTop.current = top;
      sideHlAt.current = now;
    }
    pill.style.height = `${active.offsetHeight}px`;
    pill.style.transform = `translateY(${top}px)`;
    if (!sideHlPlaced.current || jumped || rapid) {
      // 第一次出现时也别从顶上滑下来。
      sideHlPlaced.current = true;
      pill.classList.add("still");
      requestAnimationFrame(() => pill.classList.remove("still"));
    }
  }, [activeId, root.categories, root.folders, sideInput, viewport.width, viewport.height]);

  // 无边框窗口没有系统缩放边框，放 8 个小手柄交给系统去做缩放。
  const resizeHandles = (
    <>
      {(
        [
          ["n", "North", "ns-resize", "top:0;left:8px;right:8px;height:5px"],
          ["s", "South", "ns-resize", "bottom:0;left:8px;right:8px;height:5px"],
          ["w", "West", "ew-resize", "left:0;top:8px;bottom:8px;width:5px"],
          ["e", "East", "ew-resize", "right:0;top:8px;bottom:8px;width:5px"],
          ["nw", "NorthWest", "nwse-resize", "top:0;left:0;width:10px;height:10px"],
          ["ne", "NorthEast", "nesw-resize", "top:0;right:0;width:10px;height:10px"],
          ["sw", "SouthWest", "nesw-resize", "bottom:0;left:0;width:10px;height:10px"],
          ["se", "SouthEast", "nwse-resize", "bottom:0;right:0;width:10px;height:10px"],
        ] as const
      ).map(([key, direction, cursor, style]) => (
        <div
          key={key}
          style={{ position: "fixed", zIndex: 9999, cursor, ...cssFrom(style) }}
          onPointerDown={(event) => {
            event.preventDefault();
            event.stopPropagation();
            void getCurrentWindow().startResizeDragging(direction);
          }}
        />
      ))}
    </>
  );

  return (
    <div
      className="palette"
      ref={paletteRef}
      onKeyDown={onRootKeyDown}
      onMouseDown={() => {
        if (sideMenu) setSideMenu(null);
      }}
    >
      {resizeHandles}
      <aside
        className="sidebar"
        ref={sidebarRef}
        onContextMenu={(event) => {
          if ((event.target as HTMLElement).closest("[data-side]")) return;
          event.preventDefault();
          setSideMenu({ x: event.clientX, y: event.clientY, path: "", label: "" });
        }}
      >
        <i className="side-hl" ref={sideHlRef} aria-hidden="true" />
        {sideInput && (
          <div className="side-input-row">
            <input
              className="side-input"
              autoFocus
              value={sideInput.value}
              placeholder={sideInput.kind === "new" ? "分类名" : "新名字"}
              onChange={(event) => setSideInput({ ...sideInput, value: event.target.value })}
              onKeyDown={(event) => {
                event.stopPropagation();
                // 组字中的回车是输入法在选词，别当成「确定」。
                if (event.nativeEvent.isComposing) return;
                if (event.key === "Enter" || event.keyCode === 13) void commitSideInput();
                if (event.key === "Escape") setSideInput(null);
              }}
            />
            <button
              type="button"
              className="side-ok"
              title="确定"
              onClick={() => void commitSideInput()}
            >
              ✓
            </button>
          </div>
        )}
        {root.notesEnabled && (
          <>
            <button
              type="button"
              className={`side-item${activeId === "__notes__" ? " active" : ""}`}
              onClick={openNotes}
              onContextMenu={(event) => event.preventDefault()}
              onMouseEnter={() => {
                if (activeId !== "__notes__") hoverOpen(openNotes);
              }}
              onMouseLeave={hoverCancel}
            >
              <span>便签</span>
              {notes.length > 0 && <span className="count">{notes.length}</span>}
            </button>
            <div className="side-sep" />
          </>
        )}
        {root.allVisible && (
          <button
            type="button"
            className={`side-item${activeId === "__all__" ? " active" : ""}`}
            data-side="__all__"
            onClick={openAll}
            onMouseEnter={() => {
              if (activeId !== "__all__") hoverOpen(openAll);
            }}
            onMouseLeave={hoverCancel}
          >
            <span>全部</span>
          </button>
        )}

        {root.categories.filter((category) => !category.hidden).map((category) => (
          <button
            type="button"
            key={category.path}
            className={`side-item${activeId === `cat:${category.path}` ? " active" : ""}`}
            data-side={`cat:${category.path}`}
            data-path={category.path}
            onClick={() => openCategory(category)}
            onContextMenu={(event) => {
              event.preventDefault();
              event.stopPropagation();
              setSideMenu({
                x: event.clientX,
                y: event.clientY,
                path: category.path,
                label: category.name,
              });
            }}
            onMouseEnter={() => {
              if (activeId !== `cat:${category.path}`) hoverOpen(() => openCategory(category));
            }}
            onMouseLeave={hoverCancel}
          >
            <span>{category.name}</span>
          </button>
        ))}

        {root.folders.length > 0 && <div className="side-sep" />}
        {root.folders.map((folder) => (
          <button
            type="button"
            key={folder}
            className={`side-item${activeId === `pin:${folder}` ? " active" : ""}`}
            data-side={`pin:${folder}`}
            data-path={folder}
            onClick={() => openPinned(folder)}
            onContextMenu={(event) => {
              event.preventDefault();
              event.stopPropagation();
              setSideMenu({ x: event.clientX, y: event.clientY, path: folder, label: folderLabel(folder) });
            }}
            onMouseEnter={() => {
              if (activeId !== `pin:${folder}`) hoverOpen(() => openPinned(folder));
            }}
            onMouseLeave={hoverCancel}
          >
            <span>{folderLabel(folder)}</span>
          </button>
        ))}
        {sideMenu && (
          <div
            className="ctx-menu"
            ref={ctxMenuRef}
            style={{ left: sideMenu.x, top: sideMenu.y }}
            onMouseDown={(event) => event.stopPropagation()}
            onContextMenu={(event) => event.preventDefault()}
          >
            {root.root.trim().length > 0 && (
              <button
                type="button"
                onClick={() => {
                  const menu = sideMenu;
                  setSideMenu(null);
                  setSideInput({ kind: "new", path: root.root, value: "" });
                  void menu;
                }}
              >
                新建分类
              </button>
            )}
            {sideMenu.path.length > 0 && (
              <button
                type="button"
                onClick={() => {
                  const menu = sideMenu;
                  setSideMenu(null);
                  setSideInput({ kind: "rename", path: menu.path, value: menu.label });
                }}
              >
                重命名
              </button>
            )}
          </div>
        )}
      </aside>

      <section className="content">
        <div className="toolbar">
          {scope.kind === "notes" ? (
            <>
              <button
                type="button"
                className="tool-btn notes-new"
                onClick={newNote}
                title="新建便签"
              >
                ＋ 新建
              </button>
              <button
                type="button"
                className="tool-btn"
                onClick={openNotesFolder}
                title="在资源管理器里打开便签文件夹"
              >
                打开文件夹
              </button>
              <div className="crumbs">
                <span className="notes-hint">拖图到空白处新建，拖到便签上添加</span>
              </div>
            </>
          ) : (
            <>
          {/* 只有进了子文件夹才给前进/后退/上一级；停在顶层时这排是空的 */}
          {canUp && (
            <>
              <button
                type="button"
                className="tool-btn"
                disabled={backStack.length === 0}
                onClick={goBack}
                title="后退"
              >
                ←
              </button>
              <button
                type="button"
                className="tool-btn"
                disabled={forwardStack.length === 0}
                onClick={goForward}
                title="前进"
              >
                →
              </button>
              <button type="button" className="tool-btn" onClick={goUp} title="上一级">
                ↑
              </button>
            </>
          )}

          {/* 停在根目录时不显示面包屑，进了子文件夹才出现 */}
          <div className="crumbs">
            {crumbs.length > 0 && (
              <>
                <button
                  type="button"
                  data-crumb={base}
                  className={dropCrumb === base ? "crumb drop-hover" : "crumb"}
                  onClick={() => go({ scope, path: base })}
                >
                  {baseLabel}
                </button>
                {crumbs.map((crumb) => (
                  <Fragment key={crumb.path}>
                    <span className="crumb-sep">›</span>
                    <button
                      type="button"
                      data-crumb={crumb.path}
                      className={dropCrumb === crumb.path ? "crumb drop-hover" : "crumb"}
                      onClick={() => go({ scope, path: crumb.path })}
                    >
                      {crumb.name}
                    </button>
                  </Fragment>
                ))}
              </>
            )}
          </div>

          <div className="sort-wrap">
            <button
              type="button"
              className={`tool-btn${sortMenu ? " on" : ""}`}
              onClick={() => setSortMenu((open) => !open)}
              title={`排序：${SORT_LABELS[sort.key]} ${sort.dir === 1 ? "升序" : "降序"}`}
            >
              <ArrowDownWideNarrow size={16} strokeWidth={2} aria-hidden="true" />
            </button>
            {sortMenu && (
              <div className="sort-menu">
                {(Object.keys(SORT_LABELS) as SortKey[]).map((key) => (
                  <button
                    type="button"
                    key={key}
                    className={`sort-item${sort.key === key ? " active" : ""}`}
                    onClick={() => {
                      chooseSort(key);
                      setSortMenu(false);
                    }}
                  >
                    <span>{SORT_LABELS[key]}</span>
                    {sort.key === key && <span>{sort.dir === 1 ? "↑" : "↓"}</span>}
                  </button>
                ))}
              </div>
            )}
          </div>
          <button
            type="button"
            className="tool-btn"
            onClick={() => setView((current) => (current === "grid" ? "list" : "grid"))}
            title={view === "grid" ? "切换到列表" : "切换到图标"}
          >
            {view === "grid" ? (
              <List size={16} strokeWidth={2} aria-hidden="true" />
            ) : (
              <LayoutGrid size={16} strokeWidth={2} aria-hidden="true" />
            )}
          </button>
            </>
          )}
          <div className="search">
            <Search size={16} strokeWidth={2} aria-hidden="true" />
            <input
              ref={inputRef}
              value={query}
              onChange={(event) => {
                inputEditingRef.current = true;
                setQuery(event.target.value);
              }}
              onPointerDown={() => {
                inputEditingRef.current = true;
              }}
              onKeyDown={onInputKeyDown}
              aria-label={scope.kind === "notes" ? "搜索便签" : "搜索分类与当前文件夹"}
              placeholder={scope.kind === "notes" ? "搜索便签…" : "搜索文件和文件夹…"}
              spellCheck={false}
              autoComplete="off"
            />
            {query && (
              <button type="button" className="search-clear" title="清除搜索" aria-label="清除搜索"
                onMouseDown={event => event.preventDefault()}
                onClick={() => {
                  setQuery("");
                  inputEditingRef.current = true;
                  inputRef.current?.focus();
                }}>
                <X size={14}/>
              </button>
            )}
          </div>
        </div>
        {/* 列表视图的列名：和格子那边一样，点一下按这一列排序。 */}
        {view === "list" && scope.kind !== "notes" && (
          <div
            className="list-head"
            style={
              {
                "--zoom": metrics.factor,
                marginLeft: metrics.listPad,
                marginRight: metrics.listPad,
              } as React.CSSProperties
            }
          >
            {(["name", "modified", "size"] as const).map((key) => (
              <button
                type="button"
                key={key}
                className={`head-cell ${key}`}
                // 点列名不该把键盘焦点从搜索框抢走：排序完快捷键还能用。
                onPointerDown={(event) => {
                  event.preventDefault();
                  requestAnimationFrame(() => inputRef.current?.focus());
                }}
                onClick={() => chooseSort(key)}
              >
                <span>{SORT_LABELS[key]}</span>
                {sort.key === key && (
                  <span aria-hidden="true">{sort.dir === 1 ? "↑" : "↓"}</span>
                )}
              </button>
            ))}
          </div>
        )}
        <div
          className={view === "grid" ? "grid" : "list"}
          ref={gridRef}
          // 条目外框由 JS 按同一系数给尺寸，内部图标/字号由 CSS 的 --zoom 缩放。
          // 收藏视图下只藏起来、不卸载：滚动位置和多选状态都还在。
          style={
            {
              "--zoom": metrics.factor,
              display: scope.kind === "notes" ? "none" : undefined,
            } as React.CSSProperties
          }
          onScroll={(event) => {
            const element = event.currentTarget;
            setViewport((previous) =>
              previous.scrollTop === element.scrollTop
                ? previous
                : { ...previous, scrollTop: element.scrollTop },
            );
          }}
          onPointerDown={(event) => {
            // 点条目 / 空白处：之后的 Delete、Ctrl+C 作用在文件上。
            inputEditingRef.current = false;
            gesture.begin(event);
            beginMarquee(event);
          }}
          onPointerMove={moveMarquee}
          onPointerUp={endMarquee}
          onPointerCancel={endMarquee}
          onMouseMove={(event) => {
            // 按住右键划手势时别顺手改键盘光标：高亮会一路跟着鼠标跑。
            if ((event.buttons & 2) !== 0) return;
            hoverArmed.current = true;
            const tile = (event.target as HTMLElement).closest<HTMLElement>("[data-index]");
            if (!tile) return;
            const index = Number(tile.dataset.index);
            if (Number.isFinite(index) && index !== selected) setSelected(index);
          }}
        >
          {marquee && (
            <div
              className="marquee"
              style={{
                left: marquee.left,
                top: marquee.top,
                width: marquee.width,
                height: marquee.height,
              }}
            />
          )}
          {shown.length === 0 && (
            <div className="empty">
              {!hasRoot && scope.kind === "all" ? (
                <>
                  <strong>设置分类目录</strong>
                  选择一个文件夹，其子文件夹会显示在左侧。
                  <button
                    type="button"
                    className="empty-action"
                    onClick={() => void openSettings("items")}
                  >
                    选择分类目录
                  </button>
                </>
              ) : searched ? (
                <>
                  <strong>没有找到匹配的文件</strong>
                  换个关键词试试
                </>
              ) : loading ? (
                <strong>正在读取文件夹…</strong>
              ) : (
                <>
                  <strong>文件夹为空</strong>
                  拖入文件即可移动，按住 Ctrl 拖入可复制。
                  {scope.kind === "folder" && path && (
                    <button
                      type="button"
                      className="empty-action"
                      onClick={() => void invoke("launcher_open", { path })}
                    >
                      打开文件夹
                    </button>
                  )}
                </>
              )}
            </div>
          )}
          {/* 撑出总高度，真正渲染的只有可视范围那几十项。 */}
          <div className="virt-space" style={{ height: layout.total }} />
          {shown.slice(layout.start, layout.end).map((item, offset) => {
            const index = layout.start + offset;
            return (
            <div
              key={item.path}
              role="button"
              tabIndex={-1}
              className={`${view === "grid" ? "tile" : "row"}${
                index === selected ? " active" : ""
              }${picked.has(item.path) ? " picked" : ""}${
                dropTarget === item.path ? " drop-hover" : ""
              }`}
              title={`${item.name}${item.size ? `\n${formatSize(item.size)}` : ""}`}
              data-index={index}
              style={
                view === "grid"
                  ? {
                      position: "absolute",
                      left: layout.leftOf(index),
                      top: layout.topOf(index),
                      width: metrics.cellW,
                      height: metrics.tileH,
                    }
                  : {
                      position: "absolute",
                      left: metrics.listPad,
                      right: metrics.listPad,
                      top: layout.topOf(index),
                      height: metrics.rowH,
                    }
              }
              onPointerDown={(event) => {
                if (event.button !== 0) return;
                // Alt+拖动是框选，交给网格处理。
                if (event.altKey) return;
                // 点在改名框里：让它自己处理光标和选区，别抢焦点。
                if ((event.target as HTMLElement).closest(".tile-input")) return;
                const already = picked.has(item.path);
                if (event.ctrlKey || event.metaKey) {
                  setPicked((previous) => {
                    const next = new Set(previous);
                    if (next.has(item.path)) next.delete(item.path);
                    else next.add(item.path);
                    return next;
                  });
                  setSelected(index);
                  anchor.current = index;
                  return;
                }
                if (event.shiftKey) {
                  const from = anchor.current >= 0 ? anchor.current : index;
                  const [lower, upper] = from < index ? [from, index] : [index, from];
                  setPicked(new Set(shown.slice(lower, upper + 1).map((entry) => entry.path)));
                  setSelected(index);
                  return;
                }
                if (!already || picked.size <= 1) {
                  setPicked(new Set([item.path]));
                  anchor.current = index;
                }
                setSelected(index);
                requestAnimationFrame(() => inputRef.current?.focus());
                // 拖的是整批选中项；只有一个就是它自己。
                startDrag(
                  already && picked.size > 1 ? [...picked] : [item.path],
                  event,
                  () => {
                    if (already && picked.size > 1) setPicked(new Set([item.path]));
                  },
                );
              }}
              onContextMenu={(event) => {
                event.preventDefault();
                setSelected(index);
                // 右键点中的条目在多选里：菜单作用到整组，和资源管理器一致。
                // 不在多选里就先改成只选它，免得对着 A 弹菜单却删了 A+B。
                // 系统菜单一次只能带同一个文件夹里的条目（搜索结果里可能
                // 跨目录多选）：菜单和选中集合都收窄到点中的这一层，别出现
                // 「选了 3 个、只删掉 1 个」。
                const inSelection = picked.has(item.path);
                const folder = folderOf(item.path);
                const group =
                  inSelection && picked.size > 1
                    ? [
                        item.path,
                        ...[...picked].filter(
                          (path) => path !== item.path && folderOf(path) === folder,
                        ),
                      ]
                    : [item.path];
                const narrowed = inSelection && group.length < picked.size;
                if (!inSelection) setPicked(new Set([item.path]));
                else if (narrowed) setPicked(new Set(group));
                void invoke<string | null>("launcher_context_menu", {
                  paths: group,
                })
                  .then((choice) => {
                    if (narrowed) showToast("右键菜单只作用于同一文件夹里的条目");
                    if (choice === "rename") {
                      beginRename(item.path, item.name, item.isDir);
                    } else if (choice === "deleted") {
                      void refreshAll();
                    }
                  })
                  .catch((error) => showToast(String(error)));
              }}
              onDoubleClick={() => {
                // 双击文件夹 = 进去；双击文件 = 打开。
                if (item.isDir) {
                  enterFolder(item.path);
                  return;
                }
                openItem(item);
              }}
            >
              <span className="tile-icon">
                {(() => {
                  const key = iconByPath[item.path] ?? null;
                  return key ? (
                    <img
                      className={iconReady.current.has(item.path) ? "ready" : ""}
                      src={`${ICON_BASE}${key}`}
                      alt=""
                      draggable={false}
                      decoding="async"
                      loading="lazy"
                      onLoad={(event) => {
                        // 淡入只做一次：滚回来时直接出图，不再重播。
                        if (iconReady.current.has(item.path)) return;
                        iconReady.current.add(item.path);
                        event.currentTarget.classList.add("ready");
                      }}
                      onError={() => {
                        // 缓存被清掉了：放回字形，下次可见时重新要。
                        forgetIcon(item.path);
                      }}
                    />
                  ) : (
                    <span className="tile-glyph">{item.isDir ? "▢" : "▤"}</span>
                  );
                })()}
              </span>
              {editing?.path === item.path ? (
                <textarea
                  className="tile-input"
                  rows={3}
                  value={editing.name}
                  ref={renameInputRef}
                  spellCheck={false}
                  readOnly={renaming}
                  aria-label={`重命名 ${item.name}`}
                  onCompositionStart={() => {
                    composingRef.current = true;
                  }}
                  onCompositionEnd={() => {
                    composingRef.current = false;
                  }}
                  onChange={(event) =>
                    setEditing({ path: item.path, name: event.target.value })
                  }
                  onKeyDown={(event) => {
                    if (isImeKey(composingRef.current, event.nativeEvent)) return;
                    if (event.key === "Enter" || event.key === "Escape") {
                      // 文件名不能换行：回车就是确认。
                      event.preventDefault();
                      event.stopPropagation();
                      if (renaming) return;
                      if (event.key === "Enter") void commitRename(item);
                      else cancelRename();
                    }
                  }}
                  onBlur={(event) => {
                    if (skipCommit.current) {
                      skipCommit.current = false;
                      return;
                    }
                    if (renaming) return;
                    // 焦点只是在这块格子里移动（比如点了一下文字）就别急着提交。
                    const next = event.relatedTarget as HTMLElement | null;
                    const box = next?.closest<HTMLElement>("[data-index]");
                    if (box?.dataset.index === String(index)) {
                      return;
                    }
                    if (composingRef.current) {
                      return;
                    }
                    void commitRename(item);
                  }}
                  onClick={(event) => event.stopPropagation()}
                  onContextMenu={(event) => event.stopPropagation()}
                  onPointerDown={(event) => event.stopPropagation()}
                  onDoubleClick={(event) => event.stopPropagation()}
                />
              ) : (
                <span className="tile-name">{displayName(item.name)}</span>
              )}
              {view === "list" && (
                <>
                  {/* 列的顺序和表头、桌面格子一致：名称、修改时间、大小。 */}
                  <span className="row-meta date">{formatDate(item.modified)}</span>
                  <span className="row-meta">{item.isDir ? "" : formatSize(item.size)}</span>
                </>
              )}
            </div>
            );
          })}
        </div>

        {scope.kind === "notes" && (
          <div className="notes">
            {shownNotes.length === 0 ? (
              <div className="empty">
                {notesLoading && notes.length === 0 ? (
                  <strong>正在读取便签…</strong>
                ) : query.trim() ? (
                  <>
                    <strong>没有匹配的便签</strong>
                    换个关键词试试
                  </>
                ) : (
                  <>
                    <strong>还没有便签</strong>
                    新建便签，或从资源管理器拖入图片。
                    <button type="button" className="empty-action" onClick={newNote}>
                      新建便签
                    </button>
                  </>
                )}
              </div>
            ) : (
              shownNotes.map((note) => (
                <article
                  key={note.id}
                  className={`note-card${noteDrop === note.id ? " drop-hover" : ""}`}
                  data-note-id={note.id}
                  // 点一下卡片就进编辑；按钮在下面自己拦住冒泡。
                  onClick={() => void editNote(note)}
                >
                  <header className="note-head">
                    <h3 title={note.title}>{note.title}</h3>
                    <span className="note-date">{formatDate(note.modified)}</span>
                  </header>
                  {note.preview && <p className="note-preview">{note.preview}</p>}
                  {note.images.length > 0 && (
                    <div className="note-thumbs">
                      {note.images.slice(0, 3).map((image) => {
                        const key = iconByPath[image.path];
                        return (
                          <span className="note-thumb" key={image.path} title={image.name}>
                            {key ? (
                              <img
                                src={`${ICON_BASE}${key}`}
                                alt=""
                                draggable={false}
                                loading="lazy"
                              />
                            ) : (
                              <span className="note-thumb-glyph">▤</span>
                            )}
                          </span>
                        );
                      })}
                      {note.images.length > 3 && (
                        <span className="note-thumb more">+{note.images.length - 3}</span>
                      )}
                    </div>
                  )}
                  <div
                    className="note-actions"
                    // 点按钮不该冒泡成「点击卡片编辑」；连点两下「删除」只管确认删除。
                    onClick={(event) => event.stopPropagation()}
                  >
                    <button
                      type="button"
                      className={`note-pin${
                        root.notesPinned.includes(note.id) ? " on" : ""
                      }`}
                      onClick={() => togglePin(note)}
                      title={
                        root.notesPinned.includes(note.id)
                          ? "取消钉住，保留便签内容"
                          : "钉到桌面"
                      }
                    >
                      <Pin size={13} strokeWidth={2.2} />
                    </button>
                    <button
                      type="button"
                      onClick={() => sendNote(note)}
                      disabled={sendingNote !== null}
                      title={root.notesSendEnter
                        ? "在上一个窗口输入便签文字并按回车，可能直接发送消息"
                        : "在上一个窗口输入文字，末尾不额外按回车。正文换行仍会按回车。"}
                    >
                      {sendingNote === note.id ? "输入中…" : root.notesSendEnter ? "输入并回车" : "输入文字"}
                    </button>
                    <button
                      type="button"
                      onClick={() => copyNoteText(note)}
                      title="复制便签文字"
                    >
                      复制文字
                    </button>
                    {note.images.length > 0 && (
                      <button
                        type="button"
                        title="复制图片文件"
                        onClick={() => copyNoteImages(note)}
                      >
                        复制图片
                      </button>
                    )}
                    <button
                      type="button"
                      className={confirmDelete === note.id ? "danger" : undefined}
                      onClick={() => deleteNote(note)}
                    >
                      {confirmDelete === note.id ? "移至回收站" : "删除"}
                    </button>
                  </div>
                </article>
              ))
            )}
          </div>
        )}

        {draft && (
          <div
            className="note-shade"
            onMouseDown={(event) => {
              if (event.target !== event.currentTarget) return;
              // 双击卡片打开编辑时，第二下正好落在遮罩上；刚打开就忽略一下。
              if (Date.now() - draftOpenedAt.current < 350) return;
              closeDraft();
            }}
          >
            <div
              className="note-editor"
              onKeyDown={(event) => {
                if (event.nativeEvent.isComposing) return;
                // 撤销 / 重做走自己的记录：受控 textarea 的原生撤销不可靠。
                if (event.ctrlKey || event.metaKey) {
                  const key = event.key.toLowerCase();
                  if (key === "z") {
                    event.preventDefault();
                    event.stopPropagation();
                    if (event.shiftKey) noteBody.redo();
                    else noteBody.undo();
                    return;
                  }
                  if (key === "y") {
                    event.preventDefault();
                    event.stopPropagation();
                    noteBody.redo();
                    return;
                  }
                }
                if (event.key !== "Escape") return;
                event.preventDefault();
                event.stopPropagation();
                closeDraft();
              }}
            >
              <div className="note-editor-head">
                <input
                  className="note-title"
                  autoFocus
                  value={draft.title}
                  placeholder="标题"
                  spellCheck={false}
                  onChange={(event) => setDraft({ ...draft, title: event.target.value })}
                />
                {noteSave === "error" && (
                  <button type="button" className="btn" onClick={() => {
                    noteSaveIdRef.current = null;
                    noteSavedRef.current = { title: "", body: "" };
                    setDraft({ ...draft, id: null });
                    void persistDraft();
                  }}>另存副本</button>
                )}
                <span
                  className={`note-save-state${noteSave === "error" ? " error" : ""}`}
                >
                  {noteSave === "saving"
                    ? "保存中…"
                    : noteSave === "error"
                      ? "保存失败"
                      : "已保存"}
                </span>
                <button
                  type="button"
                  className="note-close"
                  title="关闭并保存"
                  // Tab 从标题直接到正文，别停在关闭按钮上；关掉用 Esc 或点。
                  tabIndex={-1}
                  onClick={closeDraft}
                >
                  ✕
                </button>
              </div>
              <textarea
                className="note-body"
                value={noteBody.value}
                placeholder="写下内容或拖入图片。支持 Markdown。输入到其他窗口时只包含文字。"
                spellCheck={false}
                // Esc 交给外面的编辑器处理（关掉正在写的便签）：这里再拦一次，
                // 光标在正文里时 Esc 就成了哑键。
                onChange={(event) => noteBody.set(event.target.value)}
              />
              {editingImages.length > 0 && (
                <div className="note-editor-images">
                  <span className="note-editor-label">
                    图片（{editingImages.length}）· 拖图片到面板上可以继续追加
                  </span>
                  <div className="note-thumbs">
                    {editingImages.map((image) => {
                      const key = iconByPath[image.path];
                      return (
                        <span className="note-thumb large" key={image.path} title={image.name}>
                          {key ? (
                            <img
                              src={`${ICON_BASE}${key}`}
                              alt=""
                              draggable={false}
                              loading="lazy"
                            />
                          ) : (
                            <span className="note-thumb-glyph">▤</span>
                          )}
                        </span>
                      );
                    })}
                  </div>
                </div>
              )}
              <div className="note-editor-foot">
                <button
                  type="button"
                  className="note-icon-btn"
                  title="撤销（Ctrl+Z）"
                  disabled={!noteBody.canUndo}
                  onClick={noteBody.undo}
                >
                  <Undo2 size={14} strokeWidth={2} />
                </button>
                <button
                  type="button"
                  className="note-icon-btn"
                  title="重做（Ctrl+Y）"
                  disabled={!noteBody.canRedo}
                  onClick={noteBody.redo}
                >
                  <Redo2 size={14} strokeWidth={2} />
                </button>
                <span className="note-editor-hint">
                  自动保存 · Ctrl+Z 撤销 · Esc 关闭
                </span>
              </div>
            </div>
          </div>
        )}

        {toast && <div role="status" className="toast">{toast}</div>}

        {/* 右键手势的轨迹层：fixed 铺满窗口，永远不吃鼠标事件。 */}
        {gesture.layer}

        <div className="foot">
          {/* 一搜索就跨所有分类找，这里跟着说清楚范围。 */}
          <span>{scope.kind === "notes" ? "便签" : searched ? "搜索结果" : baseLabel}</span>
          <span>·</span>
          <span>{scope.kind === "notes" ? `${shownNotes.length} 条` : `${shown.length} 项`}</span>
          {scope.kind !== "notes" && picked.size > 0 && <span className="picked-count">已选 {picked.size} 项</span>}
          <span className="hint-divider">·</span>
          <span className="foot-hint">
            {scope.kind === "notes" ? "点击卡片编辑 · 拖入图片添加附件"
              : searched ? "在所有分类和当前文件夹中搜索"
              : picked.size ? "拖动以移动 · 按住 Ctrl 拖动以复制"
              : "双击打开 · Alt + 拖动框选 · Alt + 滚轮缩放"}
          </span>
          <span>·</span>
          <span className="foot-keys">
            <kbd>Esc</kbd> {picked.size ? "取消选择" : query ? "清除搜索" : "收起"}
            {canUp && (
              <>
                {" · "}
                <kbd>Backspace</kbd> 上一层
              </>
            )}
          </span>
        </div>
      </section>

    </div>
  );
}

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <Launcher />
  </React.StrictMode>,
);
