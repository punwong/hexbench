import ReactDOM from "react-dom/client";
import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";

// 桌面上的悬浮图标：点一下呼出虚拟键盘，按住拖动可以换位置。
// 窗口本身是「不抢焦点」的，点它不会把用户正在用的程序切走——
// 远程软件把键盘抢走时，还能靠它把软键盘叫出来。

function Icon() {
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
        event.preventDefault();
        // 拖动交给后端跟光标挪窗口（这个窗口不抢焦点，前端拿不到可靠的屏幕坐标）；
        // 没拖动就是一次点击，展开键盘。
        void invoke<boolean>("keyboard_icon_drag")
          .then((moved) => {
            if (!moved) void invoke("keyboard_icon_click").catch(() => undefined);
          })
          .catch(() => undefined);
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
