import type { Config, GestureSettings } from "../types";
import { Card, Row, Segmented, Slider, Toggle } from "../components/ui";
import type { UpdateConfig } from "./changes";

export function GesturePage({ config, update }: { config: Config; update: UpdateConfig }) {
  const g: GestureSettings = config.launcher.gestures ?? {
    enabled: true,
    invertDirection: false,
    triggerDistance: 80,
    showTrail: true,
  };
  const set = (patch: Partial<GestureSettings>) =>
    update({ launcher: { gestures: { ...g, ...patch } } });

  return (
    <div className="stack">
      <Card title="鼠标手势">
        <Row label="启用手势">
          <Toggle checked={g.enabled} onChange={(value) => set({ enabled: value })} />
        </Row>
        <Row label="方向" hint="向左滑动对应哪个动作">
          <Segmented
            value={g.invertDirection ? "leftForward" : "leftBack"}
            options={[
              { value: "leftBack", label: "左滑 → 后退" },
              { value: "leftForward", label: "左滑 → 前进" },
            ]}
            onChange={(value) => set({ invertDirection: value === "leftForward" })}
          />
        </Row>
        <Row label="触发距离" hint="横向滑动超过这个距离才执行">
          <Slider
            value={g.triggerDistance}
            min={20}
            max={200}
            step={5}
            onChange={(value) => set({ triggerDistance: value })}
            format={(value) => `${value} px`}
          />
        </Row>
        <Row label="显示轨迹" hint="按住右键滑动时画出轨迹线，并在光标旁显示方向">
          <Toggle checked={g.showTrail} onChange={(value) => set({ showTrail: value })} />
        </Row>
      </Card>
    </div>
  );
}
