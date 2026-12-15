import { useCallback, useEffect, useRef, useState } from "react";
import ReactDOM from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Circle, LockKeyhole, Square, X } from "lucide-react";
import { MOD_VK, macroLabel, type MacroStep } from "./macros";
import type { Config, KeyboardMacro } from "./types";
import "./keyboard.css";

// 虚拟键盘：全尺寸软键盘。窗口是「不抢焦点」的，点在键上的按键由后端用
// SendInput 送给当前前台窗口——所以点击这里不会打断用户正在打字的程序。

const VK = {
  esc: 0x1b,
  f1: 0x70,
  tab: 0x09,
  caps: 0x14,
  enter: 0x0d,
  backspace: 0x08,
  space: 0x20,
  lshift: 0xa0,
  rshift: 0xa1,
  lctrl: 0xa2,
  rctrl: 0xa3,
  lalt: 0xa4,
  ralt: 0xa5,
  lwin: 0x5b,
  ins: 0x2d,
  home: 0x24,
  pgup: 0x21,
  del: 0x2e,
  end: 0x23,
  pgdn: 0x22,
  left: 0x25,
  up: 0x26,
  right: 0x27,
  down: 0x28,
  numlock: 0x90,
  numdiv: 0x6f,
  nummul: 0x6a,
  numsub: 0x6d,
  numadd: 0x6b,
  numdot: 0x6e,
} as const;

type Modifier = "shift" | "ctrl" | "alt" | "win";

const MODIFIER_VK: Record<Modifier, number> = {
  shift: 0xa0,
  ctrl: 0xa2,
  alt: 0xa4,
  win: 0x5b,
};

type KeyDef = {
  label: string;
  /** 按住 Shift 时这个键上的符号（和真实键盘一样印在键面上）。 */
  shiftLabel?: string;
  vk: number;
  /** 宽度，单位是一个标准键。 */
  units?: number;
  /** 修饰键：点一下「待按」，下一个键带着它一起发。 */
  modifier?: Modifier;
};

type Row = KeyDef[];

const key = (label: string, vk: number, units = 1, shiftLabel?: string): KeyDef => ({
  label,
  shiftLabel,
  vk,
  units,
});
const mod = (label: string, modifier: Modifier, units = 1): KeyDef => ({
  label,
  vk: MODIFIER_VK[modifier],
  units,
  modifier,
});
const letter = (char: string): KeyDef => key(char, char.toUpperCase().charCodeAt(0));


/** 主键区：和微软屏幕键盘一样的分区，只是不画边框、只用底色分层。 */
const mainRows: Row[] = [
  [
    key("Esc", VK.esc, 1.4),
    key("F1", VK.f1),
    key("F2", VK.f1 + 1),
    key("F3", VK.f1 + 2),
    key("F4", VK.f1 + 3),
    key("F5", VK.f1 + 4),
    key("F6", VK.f1 + 5),
    key("F7", VK.f1 + 6),
    key("F8", VK.f1 + 7),
    key("F9", VK.f1 + 8),
    key("F10", VK.f1 + 9),
    key("F11", VK.f1 + 10),
    key("F12", VK.f1 + 11),
    key("PrtSc", 0x2c),
    key("Del", VK.del),
  ],
  [
    key("`", 0xc0, 1, "~"),
    key("1", 0x31, 1, "!"),
    key("2", 0x32, 1, "@"),
    key("3", 0x33, 1, "#"),
    key("4", 0x34, 1, "$"),
    key("5", 0x35, 1, "%"),
    key("6", 0x36, 1, "^"),
    key("7", 0x37, 1, "&"),
    key("8", 0x38, 1, "*"),
    key("9", 0x39, 1, "("),
    key("0", 0x30, 1, ")"),
    key("-", 0xbd, 1, "_"),
    key("=", 0xbb, 1, "+"),
    key("Backspace", VK.backspace, 2),
  ],
  [
    key("Tab", VK.tab, 1.5),
    letter("q"),
    letter("w"),
    letter("e"),
    letter("r"),
    letter("t"),
    letter("y"),
    letter("u"),
    letter("i"),
    letter("o"),
    letter("p"),
    key("[", 0xdb, 1, "{"),
    key("]", 0xdd, 1, "}"),
    key("\\", 0xdc, 1.5, "|"),
  ],
  [
    key("Caps", VK.caps, 1.75),
    letter("a"),
    letter("s"),
    letter("d"),
    letter("f"),
    letter("g"),
    letter("h"),
    letter("j"),
    letter("k"),
    letter("l"),
    key(";", 0xba, 1, ":"),
    key("'", 0xde, 1, '\"'),
    key("Enter", VK.enter, 2.25),
  ],
  [
    mod("Shift", "shift", 2.25),
    letter("z"),
    letter("x"),
    letter("c"),
    letter("v"),
    letter("b"),
    letter("n"),
    letter("m"),
    key(",", 0xbc, 1, "<"),
    key(".", 0xbe, 1, ">"),
    key("/", 0xbf, 1, "?"),
    mod("Shift", "shift", 2.75),
  ],
  [
    mod("Ctrl", "ctrl", 1.25),
    mod("Win", "win", 1.25),
    mod("Alt", "alt", 1.25),
    key("Space", VK.space, 6.25),
    mod("Alt", "alt", 1.25),
    mod("Ctrl", "ctrl", 1.25),
  ],
];

/** 笔记本最下面一行：方向键挤在右侧，紧挨着数字小键盘。 */
const arrowRow: Row = [
  mod("Ctrl", "ctrl", 1.25),
  mod("Win", "win", 1.25),
  mod("Alt", "alt", 1.25),
  key("Space", VK.space, 4.75),
  mod("Alt", "alt", 1.25),
  mod("Ctrl", "ctrl", 1.25),
  key("←", VK.left),
  key("↑", VK.up),
  key("↓", VK.down),
  key("→", VK.right),
];


/** 数字小键盘：用网格摆，`+` 和 `Enter` 各占两行、`0` 占两列。 */
const numpad: Record<string, KeyDef> = {
  "numlock": key("Num", VK.numlock),
  "numdiv": key("/", VK.numdiv),
  "nummul": key("*", VK.nummul),
  "numsub": key("-", VK.numsub),
  "numadd": key("+", VK.numadd),
  "7": key("7", 0x67),
  "8": key("8", 0x68),
  "9": key("9", 0x69),
  "4": key("4", 0x64),
  "5": key("5", 0x65),
  "6": key("6", 0x66),
  "1": key("1", 0x61),
  "2": key("2", 0x62),
  "3": key("3", 0x63),
  "0": key("0", 0x60, 2),
  "numdot": key(".", VK.numdot),
  "enter": key("Enter", VK.enter),
};

function Key({
  def,
  state,
  onPress,
}: {
  def: KeyDef;
  state: "off" | "pending" | "locked";
  onPress: (def: KeyDef) => void;
}) {
  if (!def.vk) {
    return <span className="kb-key kb-key-blank" style={{ flexGrow: def.units ?? 1 }} />;
  }
  return (
    <button
      type="button"
      className={`kb-key${state === "pending" ? " kb-key-armed" : ""}${state === "locked" ? " kb-key-armed kb-key-locked" : ""}${def.modifier ? " kb-key-mod" : ""}`}
      aria-pressed={def.modifier ? state !== "off" : undefined}
      title={def.modifier ? (state === "locked" ? "已锁定，点击释放" : state === "pending" ? "下一键生效，再点一次锁定" : "点击启用，连点两次锁定") : undefined}
      style={{ flexGrow: def.units ?? 1 }}
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        event.preventDefault();
        onPress(def);
      }}
    >
      {state === "locked" && <LockKeyhole className="kb-lock-mark" aria-label="已锁定" size={11} strokeWidth={2.5} />}
      {def.shiftLabel ? (
        <span className="kb-face">
          <span className="kb-shift">{def.shiftLabel}</span>
          <span>{def.label}</span>
        </span>
      ) : (
        def.label
      )}
    </button>
  );
}

function Keyboard() {
  // 布局跟着配置走：数字小键盘可以关，主题跟着设置里的亮/暗。
  const [showNumpad, setShowNumpad] = useState(true);
  const [dark, setDark] = useState(false);
  const [hotkey, setHotkey] = useState("Alt+3");
  const [macros, setMacros] = useState<KeyboardMacro[]>([]);
  // 录制组合键：录制中点在键盘上的键只记下来，不发出去；再点一次按钮才发送。
  const [recording, setRecording] = useState(false);
  const [recorded, setRecorded] = useState<MacroStep[]>([]);
  const recordingRef = useRef(false);
  recordingRef.current = recording;
  const [saveError, setSaveError] = useState("");
  const [visible, setVisible] = useState(true);
  useEffect(() => {
    let alive = true;
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const load = () => {
      void invoke<{
        config: Config;
      }>("snapshot")
        .then((snap) => {
          if (!alive) return;
          setShowNumpad(snap.config.keyboard.numpad);
          setHotkey(snap.config.keyboard.hotkey);
          setMacros(snap.config.keyboard.macros ?? []);
          setDark(snap.config.ui.theme === "dark" || (snap.config.ui.theme === "system" && media.matches));
        })
        .catch(() => undefined);
    };
    load();
    media.addEventListener("change", load);
    const stops: Promise<() => void>[] = [
      listen("config-changed", load),
      listen("keyboard-shown", () => { setVisible(true); load(); }),
      listen("keyboard-hidden", () => { setVisible(false); }),
    ];
    return () => {
      alive = false;
      media.removeEventListener("change", load);
      for (const stop of stops) void stop.then((fn) => fn());
    };
  }, []);

  // 修饰键三态，和微软屏幕键盘一样：
  //   点一下 = 待按（只作用于下一个键）
  //   再点 = 锁定（一直生效，直到再点一下松开）
  //   再点 = 松开，同时补一次「按下 + 抬起」，所以单独点 Ctrl 也是能发出去的。
  type ModState = "off" | "pending" | "locked";
  const [mods, setMods] = useState<Record<Modifier, ModState>>({
    shift: "off",
    ctrl: "off",
    alt: "off",
    win: "off",
  });
  const modsRef = useRef(mods);
  modsRef.current = mods;
  const activeMods = () =>
    (Object.keys(modsRef.current) as Modifier[]).filter(
      (modifier) => modsRef.current[modifier] !== "off",
    );
  const [tapModifier, setTapModifier] = useState<Modifier | null>(null);
  // 三颗锁定指示灯：和真实键盘一样，Num / Caps / Scr 亮着就是锁定了。
  const [locks, setLocks] = useState<[boolean, boolean, boolean]>([false, false, false]);

  const send = useCallback((def: KeyDef) => {
    const modifiers = activeMods().map((modifier) => MODIFIER_VK[modifier]);
    void invoke("keyboard_send", { vk: def.vk, modifiers }).catch(() => undefined);
    // 待按的用掉就熄灭；锁定的继续留着。
    if (activeMods().length) {
      setMods((current) => {
        const next = { ...current };
        for (const modifier of Object.keys(next) as Modifier[]) {
          if (next[modifier] === "pending") next[modifier] = "off";
        }
        return next;
      });
    }
  }, []);

  const tapMod = useCallback((modifier: Modifier) => {
    setTapModifier(modifier);
    window.setTimeout(() => setTapModifier(null), 120);
    void invoke("keyboard_send", { vk: MODIFIER_VK[modifier], modifiers: [] }).catch(
      () => undefined,
    );
  }, []);

  const press = useCallback(
    (def: KeyDef) => {
      if (def.modifier) {
        const modifier = def.modifier;
        const state = modsRef.current[modifier];
        if (state === "off") {
          setMods((current) => ({ ...current, [modifier]: "pending" }));
        } else if (state === "pending") {
          setMods((current) => ({ ...current, [modifier]: "locked" }));
        } else {
          setMods((current) => ({ ...current, [modifier]: "off" }));
          // 松开锁定 = 单独按了一下这个修饰键。
          if (!recordingRef.current) tapMod(modifier);
        }
        return;
      }
      if (recordingRef.current) {
        // 录制中：记一步，不发。当前生效的修饰键并进这一步。
        const modifiers = activeMods().map((modifier) => MOD_VK[modifier]);
        setRecorded((current) => [...current, { vk: def.vk, modifiers }]);
        setMods((current) => {
          const next = { ...current };
          for (const modifier of Object.keys(next) as Modifier[]) {
            if (next[modifier] === "pending") next[modifier] = "off";
          }
          return next;
        });
        return;
      }
      send(def);
    },
    [send, tapMod],
  );

  // 方向键、数字小键盘做成正方形：边长就用主键区一行的实际高度。
  const bodyRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const element = bodyRef.current;
    if (!element) return;
    const update = () => {
      // 主键区 15 个单位宽，单位宽 = 一行的高度：按键横竖一样长。
      const main = element.querySelector<HTMLElement>(".kb-main");
      if (!main) return;
      const byWidth = (main.clientWidth - 14 * 6) / 15;
      const byHeight = (element.clientHeight - 5 * 6) / 6;
      const unit = Math.min(byWidth, byHeight);
      if (unit > 0) element.style.setProperty("--key-h", `${unit.toFixed(1)}px`);
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    let alive = true;
    if (!visible) return;
    const poll = () => {
      void invoke<[boolean, boolean, boolean]>("keyboard_lock_state")
        .then((state) => {
          if (alive) setLocks(state);
        })
        .catch(() => undefined);
    };
    poll();
    const timer = window.setInterval(poll, 400);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [visible]);

  const startRecord = useCallback(() => {
    setRecorded([]);
    setRecording(true);
  }, []);

  const stopRecord = useCallback(() => setRecording(false), []);

  const clearRecorded = useCallback(() => {
    setRecording(false);
    setRecorded([]);
  }, []);

  const sendRecorded = useCallback(() => {
    if (!recorded.length) return;
    // 发完先留着这条记录：想保存成常用方案就点「保存」，不保存也可以直接再录。
    setRecording(false);
    void invoke("keyboard_send_macro", { steps: recorded }).catch(() => undefined);
  }, [recorded]);

  const saveRecorded = useCallback(() => {
    if (!recorded.length) return;
    setSaveError("");
    void invoke<KeyboardMacro[]>("keyboard_append_macro", { steps: recorded })
      .then(setMacros)
      .catch((reason) => setSaveError(String(reason)));
  }, [recorded]);

  // Esc 收起键盘：和屏幕键盘一致，不用去够右上角。
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      // 录制中按 Esc 是「取消录制」，不是收起键盘。
      if (recordingRef.current) {
        setRecording(false);
        setRecorded([]);
        return;
      }
      void invoke("keyboard_hide");
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  return (
    <div className={`kb-shell${dark ? " kb-dark" : ""}`}>
      <div className="kb-bar">
        <div className="kb-tools">
          {saveError && <span role="alert">{saveError}</span>}
          <button
            type="button"
            className={`kb-rec${recording ? " kb-rec-on" : ""}`}
            aria-pressed={recording}
            title={recording ? "停止录制" : "录制组合键"}
            aria-label={recording ? "停止录制" : "录制组合键"}
            onClick={recording ? stopRecord : startRecord}
          >
            {recording ? (
              <Square size={11} strokeWidth={3} />
            ) : (
              <Circle size={11} fill="currentColor" strokeWidth={0} />
            )}
          </button>
          {(recording || recorded.length > 0) && (
            <span className="kb-recorded">
              {recorded.length ? macroLabel(recorded) : "录制中 · 点击下方按键"}
            </span>
          )}
          {recorded.length > 0 && (
            <>
              <button type="button" className="kb-macro" onClick={clearRecorded}>
                清空录制
              </button>
              <button type="button" className="kb-macro kb-send" onClick={sendRecorded}>
                回放
              </button>
              <button type="button" className="kb-macro" onClick={saveRecorded}>
                保存方案
              </button>
            </>
          )}
          {!recording &&
            macros.map((macro) => (
              <button
                type="button"
                key={macro.id}
                className="kb-macro"
                title={`回放 ${macroLabel(macro.steps)}`}
                onClick={() => {
                  void invoke("keyboard_send_macro", { steps: macro.steps }).catch(
                    () => undefined,
                  );
                }}
              >
                {macro.name}
              </button>
            ))}
        </div>
        <div className="kb-tools">
          <button
            type="button"
            className="kb-close"
            title={hotkey ? `收起（${hotkey}）` : "收起"}
            onClick={() => void invoke("keyboard_hide")}
          >
            <X size={14} strokeWidth={2.2} />
          </button>
        </div>
      </div>
      <div className="kb-body" ref={bodyRef}>
        <div className="kb-main">
          {[...mainRows.slice(0, -1), arrowRow].map((row, index) => (
            <div className="kb-row" key={index}>
              {row.map((def, position) => {
                const state = def.modifier ? mods[def.modifier] : "off";
                return (
                  <Key
                    key={position}
                    def={def}
                    state={tapModifier === def.modifier ? "pending" : state}
                    onPress={press}
                  />
                );
              })}
            </div>
          ))}
        </div>
        <div className="kb-side-right">
          <div className="kb-leds" title="NumLock / CapsLock / ScrollLock">
            {(["NUM", "CAPS", "SCR"] as const).map((label, index) => (
              <span
                key={label}
                className={`kb-led${locks[index] ? " kb-led-on" : ""}`}
              >
                {label}
              </span>
            ))}
          </div>
        {showNumpad && (
        <div className="kb-numpad">
          {Object.entries(numpad).map(([area, def]) => (
            <button
              type="button"
              key={area}
              className="kb-key kb-key-num"
              style={{ gridArea: area.length === 1 ? `n${area}` : area }}
              onPointerDown={(event) => {
                if (event.button !== 0) return;
                event.preventDefault();
                press(def);
              }}
            >
              {def.label}
            </button>
          ))}
        </div>
        )}
        </div>
      </div>
    </div>
  );
}

ReactDOM.createRoot(document.getElementById("root")!).render(<Keyboard />);
