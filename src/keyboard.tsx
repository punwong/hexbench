import { useCallback, useEffect, useRef, useState } from "react";
import ReactDOM from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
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
  vk: number;
  /** 宽度，单位是一个标准键。 */
  units?: number;
  /** 修饰键：点一下「待按」，下一个键带着它一起发。 */
  modifier?: Modifier;
};

type Row = KeyDef[];

const key = (label: string, vk: number, units = 1): KeyDef => ({ label, vk, units });
const mod = (label: string, modifier: Modifier, units = 1): KeyDef => ({
  label,
  vk: MODIFIER_VK[modifier],
  units,
  modifier,
});
const letter = (char: string): KeyDef => key(char, char.toUpperCase().charCodeAt(0));

const ok = (label: string, units = 1): KeyDef => key(label, 0, units);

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
  ],
  [
    key("`", 0xc0),
    key("1", 0x31),
    key("2", 0x32),
    key("3", 0x33),
    key("4", 0x34),
    key("5", 0x35),
    key("6", 0x36),
    key("7", 0x37),
    key("8", 0x38),
    key("9", 0x39),
    key("0", 0x30),
    key("-", 0xbd),
    key("=", 0xbb),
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
    key("[", 0xdb),
    key("]", 0xdd),
    key("\\", 0xdc, 1.5),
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
    key(";", 0xba),
    key("'", 0xde),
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
    key(",", 0xbc),
    key(".", 0xbe),
    key("/", 0xbf),
    mod("Shift", "shift", 2.75),
  ],
  [
    mod("Ctrl", "ctrl", 1.25),
    mod("Win", "win", 1.25),
    mod("Alt", "alt", 1.25),
    key("Space", VK.space, 6.25),
    mod("Alt", "alt", 1.25),
    mod("Ctrl", "ctrl", 1.25),
    mod("Win", "win", 1.25),
  ],
];

const navRows: Row[] = [
  [key("Ins", VK.ins), key("Home", VK.home), key("PgUp", VK.pgup)],
  [key("Del", VK.del), key("End", VK.end), key("PgDn", VK.pgdn)],
  [ok(""), key("↑", VK.up), ok("")],
  [key("←", VK.left), key("↓", VK.down), key("→", VK.right)],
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

function Key({ def, armed, onPress }: { def: KeyDef; armed: boolean; onPress: (def: KeyDef) => void }) {
  if (!def.vk) {
    return <span className="kb-key kb-key-blank" style={{ flexGrow: def.units ?? 1 }} />;
  }
  return (
    <button
      type="button"
      className={`kb-key${armed ? " kb-key-armed" : ""}${def.modifier ? " kb-key-mod" : ""}`}
      style={{ flexGrow: def.units ?? 1 }}
      onPointerDown={(event) => {
        event.preventDefault();
        onPress(def);
      }}
    >
      {def.label}
    </button>
  );
}

function Keyboard() {
  // 布局跟着配置走：数字小键盘可以关，主题跟着设置里的亮/暗。
  const [showNumpad, setShowNumpad] = useState(true);
  const [dark, setDark] = useState(false);
  const [hotkey, setHotkey] = useState("Alt+3");
  useEffect(() => {
    let alive = true;
    const load = () => {
      void invoke<{
        config: { keyboard: { numpad: boolean; hotkey: string }; ui: { theme: string } };
      }>("snapshot")
        .then((snap) => {
          if (!alive) return;
          setShowNumpad(snap.config.keyboard.numpad);
          setHotkey(snap.config.keyboard.hotkey || "Alt+3");
          setDark(snap.config.ui.theme === "dark");
        })
        .catch(() => undefined);
    };
    load();
    const unlisten = listen("config-changed", load);
    return () => {
      alive = false;
      void unlisten.then((stop) => stop());
    };
  }, []);

  // 修饰键是「待按」状态：点一下 Shift，它亮着，下一个键带着 Shift 发出去。
  const [armed, setArmed] = useState<Modifier[]>([]);
  const armedRef = useRef<Modifier[]>([]);
  armedRef.current = armed;
  const pressTimer = useRef<number | undefined>(undefined);

  const send = useCallback((def: KeyDef) => {
    const modifiers = armedRef.current.map((modifier) => MODIFIER_VK[modifier]);
    void invoke("keyboard_send", { vk: def.vk, modifiers }).catch(() => undefined);
    if (armedRef.current.length) {
      window.clearTimeout(pressTimer.current);
      pressTimer.current = window.setTimeout(() => setArmed([]), 120);
    }
  }, []);

  const press = useCallback(
    (def: KeyDef) => {
      if (def.modifier) {
        setArmed((current) =>
          current.includes(def.modifier!)
            ? current.filter((item) => item !== def.modifier)
            : [...current, def.modifier!],
        );
        return;
      }
      send(def);
    },
    [send],
  );

  // Esc 收起键盘：和屏幕键盘一致，不用去够右上角。
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") void invoke("keyboard_hide");
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  return (
    <div className={`kb-shell${dark ? " kb-dark" : ""}`}>
      <div className="kb-bar">
        <span className="kb-hint">
          {hotkey ? `${hotkey} 收起 · ` : ""}点击按键会送到身后的窗口
        </span>
        <button type="button" className="kb-close" onClick={() => void invoke("keyboard_hide")}>
          收起
        </button>
      </div>
      <div className="kb-body">
        <div className="kb-main">
          {mainRows.map((row, index) => (
            <div className="kb-row" key={index}>
              {row.map((def, position) => {
                const isArmed = !!def.modifier && armed.includes(def.modifier);
                return <Key key={position} def={def} armed={isArmed} onPress={press} />;
              })}
            </div>
          ))}
        </div>
        <div className="kb-nav">
          {navRows.map((row, index) => (
            <div className="kb-row" key={index}>
              {row.map((def, position) => (
                <Key key={position} def={def} armed={false} onPress={press} />
              ))}
            </div>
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
                event.preventDefault();
                send(def);
              }}
            >
              {def.label}
            </button>
          ))}
        </div>
        )}
      </div>
    </div>
  );
}

ReactDOM.createRoot(document.getElementById("root")!).render(<Keyboard />);
