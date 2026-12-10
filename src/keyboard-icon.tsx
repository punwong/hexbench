import ReactDOM from "react-dom/client";
import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";

// 桌面上的悬浮图标：点一下呼出虚拟键盘，按住拖动可以换位置。
// 窗口本身是「不抢焦点」的，点它不会把用户正在用的程序切走——
// 远程软件把键盘抢走时，还能靠它把软键盘叫出来。

function Icon() {
  const drag = useRef<{ x: number; y: number; moved: boolean } | null>(null);
  // 跟设置里的主题走：暗色主题下胶囊要变成深色，不然太扎眼。
  const [dark, setDark] = useState(false);
  useEffect(() => {
    let alive = true;
    const apply = (theme: string) => {
      const isDark =
        theme === "dark" ||
        (theme === "system" && window.matchMedia("(prefers-color-scheme: dark)").matches);
      if (alive) setDark(isDark);
    };
    const load = () => {
      void invoke<{ config: { ui: { theme: string } } }>("snapshot")
        .then((snap) => apply(snap.config.ui.theme))
        .catch(() => undefined);
    };
    load();
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = () => load();
    media.addEventListener("change", onChange);
    const unlisten = listen("config-changed", load);
    return () => {
      alive = false;
      media.removeEventListener("change", onChange);
      void unlisten.then((fn) => fn());
    };
  }, []);

  return (
    <div
      className={`kb-icon${dark ? " kb-icon-dark" : ""}`}
      title="虚拟键盘"
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        (event.target as HTMLElement).setPointerCapture(event.pointerId);
        // screenX/screenY 是窗口左上角 + 指针位置；记下差值，拖动时反推窗口位置。
        drag.current = { x: event.screenX, y: event.screenY, moved: false };
      }}
      onPointerMove={(event) => {
        const state = drag.current;
        if (!state) return;
        const dx = event.screenX - state.x;
        const dy = event.screenY - state.y;
        if (!state.moved && Math.abs(dx) + Math.abs(dy) < 4) return;
        state.moved = true;
        const left = Math.round(event.screenX - event.clientX);
        const top = Math.round(event.screenY - event.clientY);
        void invoke("keyboard_icon_move", { x: left, y: top }).catch(() => undefined);
      }}
      onPointerUp={(event) => {
        const state = drag.current;
        drag.current = null;
        if (!state) return;
        if (state.moved) {
          const left = Math.round(event.screenX - event.clientX);
          const top = Math.round(event.screenY - event.clientY);
          void invoke("keyboard_icon_save", { x: left, y: top }).catch(() => undefined);
          return;
        }
        void invoke("keyboard_icon_click").catch(() => undefined);
      }}
    >
      <span>虚拟键盘</span>
      <svg width="20" height="20" viewBox="0 0 24 24" fill="none" aria-hidden="true">
        <rect x="2" y="6" width="20" height="12" rx="2.5" stroke="currentColor" strokeWidth="1.6" />
        <path
          d="M6 10h.01M9 10h.01M12 10h.01M15 10h.01M18 10h.01M6 13h.01M9 13h.01M12 13h.01M15 13h.01M18 13h.01M8 16h8"
          stroke="currentColor"
          strokeWidth="1.6"
          strokeLinecap="round"
        />
      </svg>
    </div>
  );
}

ReactDOM.createRoot(document.getElementById("root")!).render(<Icon />);
