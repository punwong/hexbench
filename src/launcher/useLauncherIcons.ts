import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ICON_BASE } from "../fileview";

/// 拖拽预览用的预热：侧边栏每个文件夹备头一屏的图标。
export const PREVIEW_WARM = 32;

export function useLauncherIcons() {
  // 图标单独存：先出名字，图标随后分批补，切目录时不会串。
  const [iconByPath, setIconByPath] = useState<Record<string, string | null>>({});
  const iconRef = useRef<Record<string, string | null>>({});
  // 已经淡入过的图标：滚动把它重新挂出来时直接给成品，别又淡一次。
  const iconReady = useRef<Set<string>>(new Set());

  // 图标现在只回一个缓存键，真正的 PNG 由 `hbicon://` 协议直接给 WebView。
  // 已经把请求发出去、还没等到结果的路径：可见区、预取和滚动会重叠，
  // 没有这层去重，同一张图会被反复要。可见的和预取的分开记：预取过的
  // 一旦滚到眼前，还要能再要一次，让后端把它挪到队首。
  const pendingIcons = useRef<Set<string>>(new Set());
  const pendingAhead = useRef<Set<string>>(new Set());
  const flushIcons = useRef<number | null>(null);

  // 拖拽期间主线程被 DoDragDrop 的模态循环占着：`hbicon://` 的新请求要等松手才受理，
  // 取图标的命令也一样。所以那期间才显示的一屏缩略图，得现在就已经在渲染进程里。
  // 空闲时把侧边栏每个文件夹头一屏的图标都取进来，Image 对象一直持有、不放给 GC，
  // 拖着文件悬停过去时预览直接出图（内存缓存里就有，不必再请求）。
  const warmPaths = useRef<Set<string>>(new Set());
  const warmImages = useRef<HTMLImageElement[]>([]);
  const warmIcon = useCallback((path: string, key: string | null) => {
    if (!key || !warmPaths.current.has(path)) return;
    // 侧边栏再长也封顶，别让常驻面板一直涨内存。
    if (warmImages.current.length >= PREVIEW_WARM * 40) return;
    const image = new Image();
    image.src = ICON_BASE + key;
    warmImages.current.push(image);
  }, []);

  const pushIcon = useCallback((path: string, key: string | null) => {
    pendingIcons.current.delete(path);
    pendingAhead.current.delete(path);
    if (path in iconRef.current && iconRef.current[path] === key) return;
    iconRef.current[path] = key;
    warmIcon(path, key);
    // 一屏几十张图一起回来时，别每张都触发一次整表复制 + 渲染。
    if (flushIcons.current !== null) return;
    flushIcons.current = window.setTimeout(() => {
      flushIcons.current = null;
      setIconByPath({ ...iconRef.current });
    }, 60);
  }, [warmIcon]);

  // `visible` 是这一屏，`ahead` 是往后预取的一截：后端先抽可见的，
  // 滚得再快，新一屏也不用等前面的预取。
  const fillIcons = useCallback(
    (visible: string[], ahead: string[] = []) => {
      if (!visible.length && !ahead.length) return;
      for (const path of visible) pendingIcons.current.add(path);
      for (const path of ahead) pendingAhead.current.add(path);
      void invoke<Array<[string, string | null]>>("launcher_icons", { paths: visible, ahead })
        .then((ready) => {
          // 缓存命中的随返回值直接回来；没命中的后端在后台抽，
          // 每抽好一张发一条 `launcher-icon`，不用等整批。
          for (const [path, key] of ready) pushIcon(path, key);
        })
        .catch(() => {
          for (const path of visible) pendingIcons.current.delete(path);
          for (const path of ahead) pendingAhead.current.delete(path);
        });
    },
    [pushIcon],
  );

  // 后端的后台抽取每完成一张就发一条。按路径存，切目录也不会串。
  useEffect(() => {
    let alive = true;
    const stop = listen<{ path: string; key: string | null }>("launcher-icon", (event) => {
      if (alive) pushIcon(event.payload.path, event.payload.key);
    });
    return () => {
      alive = false;
      if (flushIcons.current !== null) window.clearTimeout(flushIcons.current);
      flushIcons.current = null;
      void stop.then((unlisten) => unlisten());
    };
  }, [pushIcon]);

  const forgetIcon = useCallback((path: string) => {
    delete iconRef.current[path];
    setIconByPath({ ...iconRef.current });
  }, []);

  return {
    iconByPath, iconRef, iconReady, pendingIcons, pendingAhead,
    warmPaths, warmIcon, fillIcons, forgetIcon,
  };
}
