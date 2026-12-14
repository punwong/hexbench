// 组合键方案的小工具：一步 = 一个键 + 同时按住的修饰键。
// 键盘窗口和设置页共用同一份显示规则，方案名、按钮提示才对得上。

export type MacroStep = { vk: number; modifiers: number[] };

/** 修饰键的虚拟键码（和后端 send_key_with_modifiers 一致）。 */
export const MOD_VK = {
  shift: 0xa0,
  ctrl: 0xa2,
  alt: 0xa4,
  win: 0x5b,
} as const;

/** 常见键的显示名；没收录的退回 `VK 0x…`。 */
const KEY_LABEL: Record<number, string> = {
  0x08: "Backspace",
  0x09: "Tab",
  0x0d: "Enter",
  0x13: "Pause",
  0x14: "Caps",
  0x1b: "Esc",
  0x20: "Space",
  0x21: "PgUp",
  0x22: "PgDn",
  0x23: "End",
  0x24: "Home",
  0x25: "←",
  0x26: "↑",
  0x27: "→",
  0x28: "↓",
  0x2c: "PrtSc",
  0x2d: "Ins",
  0x2e: "Del",
  0x5b: "Win",
  0x60: "Num0",
  0x61: "Num1",
  0x62: "Num2",
  0x63: "Num3",
  0x64: "Num4",
  0x65: "Num5",
  0x66: "Num6",
  0x67: "Num7",
  0x68: "Num8",
  0x69: "Num9",
  0x6a: "Num*",
  0x6b: "Num+",
  0x6d: "Num-",
  0x6e: "Num.",
  0x6f: "Num/",
  0x90: "NumLock",
  0xba: ";",
  0xbb: "=",
  0xbc: ",",
  0xbd: "-",
  0xbe: ".",
  0xbf: "/",
  0xc0: "`",
  0xdb: "[",
  0xdc: "\\",
  0xdd: "]",
  0xde: "'",
};

export function keyLabel(vk: number): string {
  const known = KEY_LABEL[vk];
  if (known) return known;
  if (vk >= 0x41 && vk <= 0x5a) return String.fromCharCode(vk);
  if (vk >= 0x30 && vk <= 0x39) return String.fromCharCode(vk);
  if (vk >= 0x70 && vk <= 0x87) return `F${vk - 0x6f}`;
  return `VK 0x${vk.toString(16)}`;
}

/** 一步的显示名，例如 `Ctrl+Alt+Del`。 */
export function stepLabel(step: MacroStep): string {
  const mods: string[] = [];
  for (const [modifier, vk] of Object.entries(MOD_VK)) {
    if (step.modifiers.includes(vk)) mods.push(modifier === "win" ? "Win" : modifier === "ctrl" ? "Ctrl" : modifier === "alt" ? "Alt" : "Shift");
  }
  // 同一个修饰键只写一次（左右两个 Shift 都发过的情况）。
  const unique = [...new Set(mods)];
  const order = ["Ctrl", "Shift", "Alt", "Win"];
  unique.sort((a, b) => order.indexOf(a) - order.indexOf(b));
  return [...unique, keyLabel(step.vk)].join("+");
}

/** 整条方案的显示名：一步就是 `Ctrl+Del`，多步用箭头连起来。 */
export function macroLabel(steps: MacroStep[]): string {
  if (!steps.length) return "还没录按键";
  return steps.map(stepLabel).join(" → ");
}

/** 从物理键盘事件里取一步：keyCode 在常用键上和虚拟键码基本一致。 */
export function stepFromEvent(event: KeyboardEvent): MacroStep | null {
  const vk = event.keyCode;
  // 浏览器可能返回通用或左右侧修饰键码。
  if (!vk || [16, 17, 18, 91, 92].includes(vk) || (vk >= 0xa0 && vk <= 0xa5)) return null;
  const modifiers: number[] = [];
  if (event.ctrlKey) modifiers.push(MOD_VK.ctrl);
  if (event.shiftKey) modifiers.push(MOD_VK.shift);
  if (event.altKey) modifiers.push(MOD_VK.alt);
  if (event.metaKey) modifiers.push(MOD_VK.win);
  return { vk, modifiers };
}
