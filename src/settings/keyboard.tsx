import { useEffect, useRef, useState } from "react";
import { macroLabel, stepFromEvent } from "../macros";
import type { Config, Snapshot } from "../types";
import { keyboardToggle } from "../api";
import { Card, Row, Slider, Toggle } from "../components/ui";
import type { UpdateConfig } from "./changes";

const HOTKEY_GROUPS: Array<{
  tool: string;
  rows: Array<{ key: "pause" | "launcher"; label: string }>;
}> = [
  {
    tool: "快捷面板",
    rows: [{ key: "launcher", label: "呼出面板" }],
  },
  {
    tool: "边缘桌面",
    rows: [{ key: "pause", label: "暂停 / 继续" }],
  },
];

function comboFrom(event: KeyboardEvent): string | null {
  if (["Control", "Alt", "Shift", "Meta"].includes(event.key)) return null;
  const parts: string[] = [];
  if (event.ctrlKey) parts.push("Ctrl");
  if (event.altKey) parts.push("Alt");
  if (event.shiftKey) parts.push("Shift");
  if (event.metaKey) parts.push("Super");
  if (parts.length === 0) return null;
  let key = event.key;
  if (key === " ") key = "Space";
  else if (key.length === 1) key = key.toUpperCase();
  parts.push(key);
  return parts.join("+");
}

function HotkeyCapture({ onCapture }: { onCapture: (combo: string) => void }) {
  const [listening, setListening] = useState(false);

  useEffect(() => {
    if (!listening) return;
    const handler = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "Escape") {
        setListening(false);
        return;
      }
      const combo = comboFrom(event);
      if (combo) {
        onCapture(combo);
        setListening(false);
      }
    };
    window.addEventListener("keydown", handler, true);
    return () => window.removeEventListener("keydown", handler, true);
  }, [listening, onCapture]);

  return (
    <button
      type="button"
      className="btn"
      onClick={() => setListening(true)}
      // 点别处就去听别的控件了，别一直挂着「按下组合键…」。
      onBlur={() => setListening(false)}
      aria-label="设置热键"
    >
      {listening ? "按下组合键…" : "设置热键"}
    </button>
  );
}


/** 虚拟键盘：热键、悬浮图标、数字小键盘。 */
export function KeyboardPage({
  config,
  update,
  snap,
}: {
  config: Config;
  update: UpdateConfig;
  snap: Snapshot;
}) {
  const keyboard = config.keyboard;
  const macros = keyboard.macros ?? [];
  // 正在录制哪条方案（录的是真实的键盘按键，方便一次录下标点、方向之类）。
  const [recordingId, setRecordingId] = useState<string | null>(null);
  const recordingRef = useRef<string | null>(null);
  recordingRef.current = recordingId;
  const patchMacros = (items: typeof macros) => update({ keyboard: { macros: items } });

  useEffect(() => {
    if (!recordingId) return;
    const onKey = (event: KeyboardEvent) => {
      const step = stepFromEvent(event);
      if (!step) return;
      event.preventDefault();
      const id = recordingRef.current;
      if (!id) return;
      update((current) => ({
        keyboard: {
          macros: (current.keyboard.macros ?? []).map((macro) =>
            macro.id === id ? { ...macro, steps: [...macro.steps, step] } : macro,
          ),
        },
      }));
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [recordingId, update]);
  return (
    <div className="stack">
      <Card
        title="虚拟键盘"
        action={
          <button type="button" className="btn" onClick={() => void keyboardToggle()}>
            试一下
          </button>
        }
      >
        <Row
          label="启用虚拟键盘"
          hint="用热键或者桌面上的悬浮图标呼出一块全尺寸软键盘；点在上面的按键会送到当前前台窗口，不会打断你正在打字的程序"
        >
          <Toggle
            checked={keyboard.enabled}
            onChange={(value) => update({ keyboard: { enabled: value } })}
          />
        </Row>
        <Row label="呼出快捷键" hint="和快捷面板一样，按一次呼出、再按一次收起">
          <div className="hotkey-cell">
            <code>{keyboard.hotkey || "未设置"}</code>
            <HotkeyCapture onCapture={(combo) => update({ keyboard: { hotkey: combo } })} />
            <button
              type="button"
              className="btn"
              onClick={() => update({ keyboard: { hotkey: "" } })}
            >
              清除
            </button>
          </div>
        </Row>
        <Row
          label="显示悬浮图标"
          hint="桌面上放一个小图标，点一下就能呼出键盘，可以拖到任意位置——远程软件把键盘抢走时用它最方便"
        >
          <Toggle checked={keyboard.floatingIcon} onChange={(floatingIcon) => update({ keyboard: { floatingIcon } })} />
        </Row>
        <Row label="键盘大小" hint="占工作区宽度的比例；高度按内容自动算，比例不变">
          <Slider
            value={keyboard.sizePercent ?? 65}
            min={35}
            max={100}
            step={1}
            onChange={(value) => update({ keyboard: { sizePercent: value } })}
            format={(value) => `${value}%`}
          />
        </Row>
        <Row label="带数字小键盘" hint="屏幕比较窄时可以关掉，键盘会窄一些">
          <Toggle
            checked={keyboard.numpad}
            onChange={(value) => update({ keyboard: { numpad: value } })}
          />
        </Row>
        {snap.hotkeyError && (
          <p className="sub" style={{ color: "#b42318", margin: 0 }}>
            {snap.hotkeyError}
          </p>
        )}
      </Card>

      <Card
        title="组合键方案"
        action={
          <button
            type="button"
            className="btn"
            onClick={() =>
              patchMacros([
                ...macros,
                {
                  id: `macro-${Date.now().toString(36)}`,
                  name: `方案 ${macros.length + 1}`,
                  steps: [],
                },
              ])
            }
          >
            新建方案
          </button>
        }
      >
        {macros.length === 0 ? (
          <p className="sub" style={{ margin: 0 }}>
            录几组常用的组合键（比如 Ctrl+Alt+Del、Alt+F4），键盘顶部会多出按钮，点一下直接发送。
          </p>
        ) : (
          macros.map((macro) => (
            <Row key={macro.id} label={macroLabel(macro.steps)}>
              <div className="hotkey-cell">
                <input
                  className="profile-name-input"
                  value={macro.name}
                  onChange={(event) =>
                    patchMacros(
                      macros.map((item) =>
                        item.id === macro.id ? { ...item, name: event.target.value } : item,
                      ),
                    )
                  }
                />
                <button
                  type="button"
                  className="btn"
                  onClick={() => setRecordingId(recordingId === macro.id ? null : macro.id)}
                >
                  {recordingId === macro.id ? "停止录制" : "录制"}
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() =>
                    patchMacros(
                      macros.map((item) =>
                        item.id === macro.id ? { ...item, steps: [] } : item,
                      ),
                    )
                  }
                >
                  清空
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => {
                    if (recordingId === macro.id) setRecordingId(null);
                    patchMacros(macros.filter((item) => item.id !== macro.id));
                  }}
                >
                  删除
                </button>
              </div>
            </Row>
          ))
        )}
        {recordingId && (
          <p className="sub" style={{ margin: 0 }}>
            正在录制：直接按键盘上的组合键，每按一下记一步，按「停止录制」结束。
          </p>
        )}
      </Card>
    </div>
  );
}

export function HotkeysPage({
  config,
  update,
  snap,
}: {
  config: Config;
  update: UpdateConfig;
  snap: Snapshot;
}) {
  return (
    <div className="stack">
      {HOTKEY_GROUPS.map((group) => (
        <Card key={group.tool} title={group.tool}>
          {group.rows.map((row) => (
            <Row key={row.key} label={row.label}>
              <div className="hotkey-cell">
                <code>{config.hotkeys[row.key] || "未设置"}</code>
                <HotkeyCapture
                  onCapture={(combo) => update({ hotkeys: { [row.key]: combo } })}
                />
                <button
                  type="button"
                  className="btn"
                  onClick={() => update({ hotkeys: { [row.key]: "" } })}
                >
                  清除
                </button>
              </div>
            </Row>
          ))}
        </Card>
      ))}

      {snap.hotkeyError && (
        <p className="sub" style={{ color: "#b42318", margin: 0 }}>
          {snap.hotkeyError}
        </p>
      )}
    </div>
  );
}
