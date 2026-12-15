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
        <Row label="启用手势" hint="在快捷面板或桌面格子中，按住鼠标右键左右滑动即可后退或前进。">
          <Toggle checked={g.enabled} onChange={(value) => set({ enabled: value })} />
        </Row>
        <fieldset className="fieldset" disabled={!g.enabled}>
        <Row label="左滑操作" hint="向右滑动执行相反操作。">
          <Segmented
            value={g.invertDirection ? "leftForward" : "leftBack"}
            options={[
              { value: "leftBack", label: "后退" },
              { value: "leftForward", label: "前进" },
            ]}
            onChange={(value) => set({ invertDirection: value === "leftForward" })}
          />
        </Row>
        <Row label="触发距离" hint="横向滑动达到这个距离后生效。">
          <Slider
            value={g.triggerDistance}
            min={20}
            max={200}
            step={5}
            onChange={(value) => set({ triggerDistance: value })}
            format={(value) => `${value} px`}
          />
        </Row>
        <Row label="显示轨迹" hint="滑动时显示轨迹线和方向。">
          <Toggle checked={g.showTrail} onChange={(value) => set({ showTrail: value })} />
        </Row>
        </fieldset>
      </Card>
    </div>
  );
}
