import { ChevronRight, Folder, Globe, KeyRound, Palette, AlertTriangle } from "lucide-react";
import type { Config, Snapshot } from "../types";
import { Toggle } from "../components/ui";
import type { UpdateConfig } from "./changes";
import { pages, type Destination } from "./navigation";

type Tool = "launcher" | "edge" | "desktop" | "keyboard";

// Miniature views of the four tools use the same frame and stroke weight.
function Illustration({ tool }: { tool: Tool }) {
  return <svg className="tool-art" width="76" height="52" viewBox="0 0 76 52"
    fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
    {tool === "launcher" && <>
      <rect x="9" y="6" width="58" height="40" rx="6" />
      <path d="M26 7v38M15 15h5m-5 6h5m-5 6h3M33 14h26" />
      {[32, 43, 54].map(x => <rect key={x} x={x} y="21" width="7" height="7" rx="1.5" fill="currentColor" opacity=".7"/>)}
      <path d="M33 35h5m6 0h5m6 0h5"/>
    </>}
    {tool === "edge" && <>
      <rect x="13" y="7" width="50" height="33" rx="4"/>
      <path d="M31 46h14M38 40v6M26 24h23m-6-6 6 6-6 6"/>
      <path strokeWidth="3.2" d="M7 17v13m62-13v13"/>
    </>}
    {tool === "desktop" && <>
      <rect x="7" y="7" width="28" height="38" rx="4"/>
      <rect x="41" y="7" width="28" height="16" rx="4"/>
      <rect x="41" y="29" width="28" height="16" rx="4"/>
      <path d="M13 14h10m24 0h9m-9 22h11"/>
      <path strokeWidth="4" strokeDasharray="1 7" d="M14 23h18M14 31h18"/>
    </>}
    {tool === "keyboard" && <>
      <rect x="5" y="10" width="66" height="33" rx="5" />
      <path strokeWidth="3.5" strokeDasharray="1 7" d="M13 18h51M16 26h44"/>
      <path strokeWidth="3" d="M14 34h3m7 0h26m8 0h4"/>
    </>}
  </svg>;
}

const shortcuts: [typeof Globe, Destination][] = [
  [Folder, { page: "launcher", tab: "items", title: "分类目录" }],
  [Globe, { page: "launcher", tab: "sites", title: "内置网页" }],
  [KeyRound, { page: "hotkeys", title: "快捷键" }],
  [Palette, { page: "general", title: "主题" }],
];

export function Overview({ snap, config, update, onOpen, onPick }: {
  snap: Snapshot;
  config: Config;
  update: UpdateConfig;
  onOpen: (page: Tool) => void;
  onPick: (item: Destination) => void;
}) {
  const { launcher, desktop, keyboard, trigger } = config;
  const rules = desktop.fences.reduce((total, fence) => total + (fence.rules?.length ?? 0), 0);
  const side = { both: "左右边缘", left: "左边缘", right: "右边缘" }[trigger.sides];
  const tools: { tool: Tool; hint: string; enabled: boolean; keycap?: string; toggle: (value: boolean) => void }[] = [
    { tool: "launcher", keycap: config.hotkeys.launcher, enabled: launcher.enabled,
      hint: [launcher.root ? "已设置分类" : "未设置分类", launcher.folders.length + " 个固定文件夹",
        launcher.webEnabled && launcher.sites.length + " 个网页", config.notes.enabled && "便签"].filter(Boolean).join(" · "),
      toggle: enabled => update({ launcher: { enabled } }) },
    { tool: "edge", enabled: config.enabled,
      hint: [snap.paused && "已暂停", side, snap.desktopCount ? snap.desktopCount + " 个虚拟桌面" : "切换虚拟桌面"].filter(Boolean).join(" · "),
      toggle: enabled => update({ enabled }) },
    { tool: "desktop", enabled: desktop.enabled,
      hint: desktop.fences.length ? `${desktop.fences.length} 个格子 · ${rules} 条整理规则` : "选择文件夹或新建收纳盒",
      toggle: enabled => update({ desktop: { enabled } }) },
    { tool: "keyboard", enabled: keyboard.enabled, keycap: keyboard.hotkey,
      hint: [keyboard.floatingIcon ? "显示悬浮图标" : "隐藏悬浮图标", keyboard.numpad ? "含数字小键盘" : "紧凑布局"].join(" · "),
      toggle: enabled => update({ keyboard: { enabled } }) },
  ];
  return (
    <div className="stack overview">
      {snap.hotkeyError && <button className="shortcut-warning" onClick={() => onPick({ page: "hotkeys", title: "快捷键" })}>
        <AlertTriangle size={16}/>快捷键注册失败，检查是否存在冲突<ChevronRight size={16}/>
      </button>}
      <section aria-label="工具" className="tools">
        {tools.map(({tool, hint, enabled, keycap, toggle}) =>
          <div key={tool} className={`tool ${enabled ? "" : "inactive"}`}>
            <button className="tool-open" onClick={() => onOpen(tool)} aria-label={"设置" + pages[tool]}>
              <Illustration tool={tool}/>
              <span className="tool-text">
                <span className="tool-name">{pages[tool]}{keycap && <kbd>{keycap}</kbd>}</span>
                <span className="tool-hint" title={hint}>{hint}</span>
              </span>
              <ChevronRight size={16}/>
            </button>
            <Toggle label={"启用" + pages[tool]} checked={enabled} onChange={toggle} />
          </div>)}
      </section>
      <div className="quick-links" aria-label="常用设置">
        {shortcuts.map(([Icon, item]) => <button key={item.title} onClick={() => onPick(item)}>
          <Icon size={15}/>{item.title}
        </button>)}
      </div>
    </div>
  );
}
