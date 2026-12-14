import type { ReactNode } from "react";
import { Crosshair, Keyboard, LayoutGrid, Rocket } from "lucide-react";
import type { Config, Snapshot } from "../types";
import { Card, Toggle } from "../components/ui";
import type { UpdateConfig } from "./changes";

function ToolRow({
  icon,
  name,
  hint,
  keycap,
  enabled,
  onToggle,
  onOpen,
}: {
  icon: ReactNode;
  name: string;
  hint: string;
  keycap?: string;
  enabled: boolean;
  onToggle: (value: boolean) => void;
  onOpen: () => void;
}) {
  return (
    <div className="tool">
      <span className="tool-icon">{icon}</span>
      <span className="tool-text">
        <span className="tool-name">
          {name}
          {keycap && <kbd>{keycap}</kbd>}
        </span>
        <span className="tool-hint">{hint}</span>
      </span>
      <button type="button" className="btn" onClick={onOpen}>
        设置
      </button>
      <Toggle checked={enabled} onChange={onToggle} />
    </div>
  );
}

export function Overview({
  snap,
  config,
  update,
  onOpen,
}: {
  snap: Snapshot;
  config: Config;
  update: UpdateConfig;
  onOpen: (page: "edge" | "launcher" | "desktop" | "keyboard") => void;
}) {
  const desktops = snap.desktopCount;
  return (
    <div className="stack">
      <Card title="工具">
        <div className="tools">
          <ToolRow
            icon={<Rocket size={18} />}
            name="快捷面板"
            hint="呼出面板，找文件、搬文件、写便签"
            keycap={config.hotkeys.launcher}
            enabled={config.launcher.enabled}
            onToggle={(value) => update({ launcher: { enabled: value } })}
            onOpen={() => onOpen("launcher")}
          />

          <ToolRow
            icon={<Crosshair size={18} />}
            name="边缘桌面"
            hint={
              desktops
                ? `鼠标贴到屏幕最外侧边缘切换虚拟桌面（当前 ${desktops} 个）`
                : "鼠标贴到屏幕最外侧边缘切换虚拟桌面"
            }
            enabled={config.enabled}
            onToggle={(value) => update({ enabled: value })}
            onOpen={() => onOpen("edge")}
          />
          <ToolRow
            icon={<LayoutGrid size={18} />}
            name="桌面格子"
            hint="把文件夹钉在桌面上，随时取用"
            enabled={config.desktop.enabled}
            onToggle={(value) => update({ desktop: { enabled: value } })}
            onOpen={() => onOpen("desktop")}
          />
          <ToolRow
            icon={<Keyboard size={18} />}
            name="虚拟键盘"
            hint={
              config.keyboard.hotkey
                ? `热键呼出的全尺寸软键盘（${config.keyboard.hotkey}）`
                : "热键呼出的全尺寸软键盘"
            }
            keycap={config.keyboard.hotkey}
            enabled={config.keyboard.enabled}
            onToggle={(value) => update({ keyboard: { enabled: value } })}
            onOpen={() => onOpen("keyboard")}
          />
        </div>
      </Card>
    </div>
  );
}
