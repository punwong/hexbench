import "./shell";
import "./palette.css";
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { TriggerPreview } from "./components/TriggerPreview";
import { applyTheme } from "./theme";
import type { MonitorDto, Theme, TriggerSettings } from "./types";

interface Payload {
  generation: number;
  monitors: MonitorDto[];
  trigger: TriggerSettings;
  theme: Theme;
}

function Overlay() {
  const [preview, setPreview] = useState<Payload | null>(null);

  useEffect(() => {
    let active = true;
    let latest = 0;
    const show = (payload: Payload | null) => {
      if (!active || !payload || payload.generation <= latest) return;
      latest = payload.generation;
      applyTheme(payload.theme);
      setPreview(payload);
    };

    // A fresh WebView may miss the opening event. Read immediately even if
    // the subscription fails, then close the gap after registration.
    const readFrame = () => invoke<Payload | null>("overlay_zones").then(show);
    void readFrame().catch(console.error);
    const unlisten = listen<Payload>("overlay-zones", ({ payload }) => show(payload), {
      target: "overlay",
    });
    void unlisten.then(readFrame).catch(console.error);
    return () => {
      active = false;
      void unlisten.then((stop) => stop()).catch(console.error);
    };
  }, []);

  useEffect(() => {
    if (!preview) return;
    const frame = requestAnimationFrame(() => {
      const bands = document.querySelectorAll<SVGRectElement>(".screen-preview .trigger-area");
      const edges = document.querySelectorAll(".screen-preview .trigger-edge");
      if (!bands.length || !bands[0].getBoundingClientRect().height) return;
      void invoke("overlay_rendered", {
        generation: preview.generation,
        bands: bands.length,
        edges: edges.length,
      }).catch(console.error);
    });
    return () => cancelAnimationFrame(frame);
  }, [preview]);

  return preview && (
    <TriggerPreview monitors={preview.monitors} trigger={preview.trigger} fullscreen />
  );
}

createRoot(document.getElementById("root")!).render(<Overlay />);
