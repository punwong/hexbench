import { useEffect, useRef, useState } from "react";
import { macroLabel, stepFromEvent } from "../macros";
import type { Config, Snapshot } from "../types";
import { setKeyboardVisible } from "../api";
import { Card, Row, Slider, Toggle } from "../components/ui";
import type { UpdateConfig } from "./changes";

const HOTKEY_GROUPS: Array<{
  tool: string;
  rows: Array<{ key: "pause" | "launcher"; label: string }>;
}> = [
  {
    tool: "快捷面板",
    rows: [{ key: "launcher", label: "打开或收起面板" }],
  },
  {
    tool: "边缘切换",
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
      // 点别处就去听别的控件了，别一直挂着「请按键 · Esc 取消」。
      onBlur={() => setListening(false)}
      aria-label="设置快捷键"
    >
      {listening ? "请按键 · Esc 取消" : "设置快捷键"}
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
    <div className="stack" data-recording={recordingId ?? undefined}>
      <Card
        title="启用与显示"
        action={
          <button type="button" className="btn" disabled={!keyboard.enabled} onClick={() => void setKeyboardVisible(!snap.keyboardVisible)}>
            {snap.keyboardVisible ? "收起键盘" : "显示键盘"}
          </button>
        }
      >
        <Row
          label="启用虚拟键盘"
          hint="按键会输入到当前活动窗口。"
        >
          <Toggle
            checked={keyboard.enabled}
            onChange={(value) => update({ keyboard: { enabled: value } })}
          />
        </Row>
        <Row label="呼出快捷键" hint="再次按下可收起键盘。">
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
          hint="点击图标打开键盘，拖动可调整位置。"
        >
          <Toggle checked={keyboard.floatingIcon} onChange={(floatingIcon) => update({ keyboard: { floatingIcon } })} />
        </Row>
      </Card>
      <Card title="键盘布局">
        <Row label="键盘大小" hint="按工作区宽度等比例缩放。">
          <Slider
            value={keyboard.sizePercent ?? 65}
            min={35}
            max={100}
            step={1}
            onChange={(value) => update({ keyboard: { sizePercent: value } })}
            format={(value) => `${value}%`}
          />
        </Row>
        <Row label="显示数字小键盘" hint="关闭后可为其他按键留出更多空间。">
          <Toggle
            checked={keyboard.numpad}
            onChange={(value) => update({ keyboard: { numpad: value } })}
          />
        </Row>
        {snap.hotkeyError && (
          <p className="sub" style={{ color: "var(--danger)", margin: 0 }}>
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
            新建方案，录制要依次按下的键。点击虚拟键盘顶部的方案名称即可回放。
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
                  清空录制
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => {
                    if (recordingId === macro.id) setRecordingId(null);
                    patchMacros(macros.filter((item) => item.id !== macro.id));
                  }}
                >
                  删除方案
                </button>
              </div>
            </Row>
          ))
        )}
        {recordingId && (
          <p className="sub" style={{ margin: 0 }}>
            按下要录制的键，完成后点击「停止录制」。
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
      <Card title="虚拟键盘">
        <Row label="打开或收起键盘">
          <div className="hotkey-cell">
            <code>{config.keyboard.hotkey || "未设置"}</code>
            <HotkeyCapture onCapture={hotkey => update({ keyboard: { hotkey } })} />
            <button type="button" className="btn" disabled={!config.keyboard.hotkey}
              onClick={() => update({ keyboard: { hotkey: "" } })}>清除</button>
          </div>
        </Row>
      </Card>

      {snap.hotkeyError && (
        <p className="sub" style={{ color: "var(--danger)", margin: 0 }}>
          {snap.hotkeyError}
        </p>
      )}
    </div>
  );
}
