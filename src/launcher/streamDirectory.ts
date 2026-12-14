import { Channel, invoke } from "@tauri-apps/api/core";
import type { LauncherPage, LauncherItem } from "../fileview";

// A directory can produce hundreds of pages. Index each path once and publish
// at most one batch per frame, with a final synchronous flush on completion.
export async function streamDirectory(
  path: string,
  current: () => boolean,
  append: (items: LauncherItem[]) => void,
) {
  const channel = new Channel<LauncherPage>();
  const known = new Set<string>();
  const pending: LauncherItem[] = [];
  let frame = 0;
  const flush = () => {
    frame = 0;
    if (current() && pending.length) append(pending.splice(0));
  };
  channel.onmessage = (page) => {
    if (!current()) return;
    for (const item of page.items) {
      if (known.has(item.path)) continue;
      known.add(item.path);
      pending.push(item);
    }
    if (page.done) {
      if (frame) cancelAnimationFrame(frame);
      flush();
    } else if (!frame) {
      frame = requestAnimationFrame(flush);
    }
  };
  await invoke("launcher_items_stream", { path, onPage: channel });
}
