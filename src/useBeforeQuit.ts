import { useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

// Keep the subscription stable through every keystroke. A failed reply is
// treated as an unconfirmed save by the tray, never as consent to discard.
export function useBeforeQuit(flush: () => Promise<boolean>) {
  const current = useRef(flush);
  current.current = flush;
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    let active = true;
    const stop = listen<number>("prepare-quit", async ({ payload: id }) => {
      if (!active) return;
      const saved = await current.current().catch(() => false);
      await invoke("quit_saved", { id, saved });
    });
    return () => {
      active = false;
      void stop.then((dispose) => dispose());
    };
  }, []);
}
