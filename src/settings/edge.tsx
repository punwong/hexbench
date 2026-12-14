import { edgeTabs, type EdgeTab } from "./navigation";
import { Dialog } from "../components/ui";
import { useEffect, useRef, useState } from "react";
import type { Config, DisplayProfile, MonitorDto, RunningApp } from "../types";
import {
  onAppPicked,
  pickApp,
  profileApply,
  profileCapture,
  profileDelete,
  profileRename,
  runningApps,
} from "../api";
import { TriggerPreview } from "../components/TriggerPreview";
import {
  Card,
  EmptyState,
  NumberField,
  Row,
  Segmented,
  Slider,
  Tabs,
  Toggle,
} from "../components/ui";
import type { UpdateConfig } from "./changes";

export function EdgePage({
  tab, setTab,
  config,
  update,
  monitors,
  onPreview,
}: {
  tab: EdgeTab;
  setTab: (value: EdgeTab) => void;
  config: Config;
  update: UpdateConfig;
  monitors: MonitorDto[];
  onPreview: () => void;
}) {

  const profiles = config.profiles;
  // 方案列表里的改名：同一时间只开一个输入框。
  const [renaming, setRenaming] = useState<string | null>(null);
  const [draftName, setDraftName] = useState("");
  const [error, setError] = useState<string | null>(null);

  const saveCurrent = () => {
    setError(null);
    void profileCapture()
      .catch((problem) => setError(String(problem)));
  };

  const applyProfile = (id: string) => {
    setError(null);
    void profileApply(id).catch((problem) => setError(String(problem)));
  };

  const removeProfile = (profile: DisplayProfile) => {
    setError(null);
    if (renaming === profile.id) setRenaming(null);
    void profileDelete(profile.id).catch((problem) => setError(String(problem)));
  };

  const startRename = (profile: DisplayProfile) => {
    setRenaming(profile.id);
    setDraftName(profile.name);
  };

  const commitRename = (id: string) => {
    const name = draftName.trim();
    setRenaming(null);
    if (!name) return;
    void profileRename(id, name).catch((problem) => setError(String(problem)));
  };

  return (
    <div className="stack">
      <Card>
        <Row label="启用边缘切换">
          <Toggle
            checked={config.enabled}
            onChange={(value) => update({ enabled: value })}
          />
        </Row>
      </Card>

      <Tabs value={tab} options={edgeTabs} onChange={setTab} />
      {tab === "profiles" ? (
      <Card
        title="显示器方案"
        action={
          <button type="button" className="btn" onClick={saveCurrent}>
            保存当前布局
          </button>
        }
      >
        <Row
          label="按屏幕组合自动切换"
          hint="连接或断开显示器时自动应用对应布局。首次使用的屏幕组合会保存为新方案。"
        >
          <Toggle
            checked={profiles.autoSwitch}
            onChange={(value) => update({ profiles: { autoSwitch: value } })}
          />
        </Row>
        {profiles.items.length === 0 ? (
          <EmptyState
            title="还没有方案"
            hint="点击「保存当前布局」，为这组显示器创建方案。"
          />
        ) : (
          <div className="profile-list">
            {profiles.items.map((profile) => (
              <div className="profile-row" key={profile.id}>
                {renaming === profile.id ? (
                  <input
                    className="profile-name-input"
                    value={draftName}
                    autoFocus
                    onChange={(event) => setDraftName(event.target.value)}
                    onKeyDown={(event) => {
                      if (event.key === "Enter") commitRename(profile.id);
                      if (event.key === "Escape") setRenaming(null);
                    }}
                    onBlur={() => commitRename(profile.id)}
                  />
                ) : (
                  <div className="profile-main">
                    <span className="profile-name">
                      {profile.name}
                      {profile.id === profiles.active && (
                        <em className="profile-active">当前</em>
                      )}
                    </span>
                    <span className="profile-summary">{profile.summary}</span>
                  </div>
                )}
                <div className="profile-actions">
                  <button
                    type="button"
                    className="btn"
                    disabled={profile.id === profiles.active}
                    onClick={() => applyProfile(profile.id)}
                  >
                    应用
                  </button>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => startRename(profile)}
                  >
                    重命名
                  </button>
                  <button
                    type="button"
                    className="btn danger"
                    onClick={() => removeProfile(profile)}
                  >
                    删除
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
        {error && <p className="sub">{error}</p>}
      </Card>
      ) : tab === "trigger" ? (
        <>
          <TriggerPage
            config={config}
            update={update}
            monitors={monitors}
            onPreview={onPreview}
          />
        </>
      ) : (
        <GuardsPage config={config} update={update} />
      )}
    </div>
  );
}
export function TriggerPage({
  config,
  update,
  monitors,
  onPreview,
}: {
  config: Config;
  update: UpdateConfig;
  monitors: MonitorDto[];
  onPreview: () => void;
}) {
  const trigger = config.trigger;
  const positionLabel =
    trigger.position === "bottom" ? "底部" : trigger.position === "top" ? "顶部" : "上下";
  const sidesLabel =
    trigger.sides === "both" ? "两侧" : trigger.sides === "left" ? "仅左" : "仅右";
  const percent = Math.round(trigger.ratio * 100);
  const screen = monitors.find(m => m.primary) ?? monitors[0];
  const corners = trigger.position === "both" && trigger.sides === "both";

  return (
    <div className="stack">
      <Card
        title="触发预览"
        action={
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <span className="sub">
              {positionLabel} {percent}% · {sidesLabel}
              {corners ? "（四角）" : ""}
            </span>
            <button
              type="button"
              className="btn"
              title="在屏幕上显示 5 秒"
              onClick={onPreview}
            >
              在屏幕上预览
            </button>
          </div>
        }
      >
        <div className={monitors.length === 1 ? "trigger-preview single" : "trigger-preview"}>
          <TriggerPreview monitors={monitors} trigger={trigger} />
          <div className="trigger-caption">
            {screen && <span className="trigger-height">
              {monitors.length > 1 ? "主屏" : ""}{trigger.position === "both" ? "上下各" : positionLabel}
              {" "}{Math.round(screen.h * trigger.ratio)} px
            </span>}
            <div className="legend">
              <span><i className="swatch area" />触发带</span>
              <span><i className="swatch edge" />可触发边缘</span>
            </div>
            <span className="sub">{monitors.length > 1
              ? "屏幕拼接处不触发。"
              : "将鼠标移到加深的边缘即可切换。"}</span>
          </div>
        </div>
      </Card>

      <Card title="触发区域">
        <Row label="垂直位置" hint="选择「上下」和「两侧」即可在屏幕四角触发。">
          <Segmented
            value={config.trigger.position}
            options={[
              { value: "bottom", label: "底部" },
              { value: "top", label: "顶部" },
              { value: "both", label: "上下" },
            ]}
            onChange={(value) => update({ trigger: { position: value } })}
          />
        </Row>
        <Row label="触发边缘">
          <Segmented
            value={config.trigger.sides}
            options={[
              { value: "both", label: "两侧" },
              { value: "left", label: "仅左" },
              { value: "right", label: "仅右" },
            ]}
            onChange={(value) => update({ trigger: { sides: value } })}
          />
        </Row>
        <Row label="区域高度" hint="按各显示器的高度计算。">
          <Slider
            value={Math.round(config.trigger.ratio * 100)}
            min={3}
            max={50}
            step={1}
            onChange={(value) => update({ trigger: { ratio: value / 100 } })}
            format={(value) => `${value}%`}
          />
        </Row>
      </Card>

      {/* 调好触发带就够用了；时序、光标回位、轮询这些平时不用动，收起来。 */}
      <Card>
        <details className="adv-details">
          <summary>高级选项 · 响应速度与光标</summary>
          <Row label="触发等待时间" hint="在触发区域停留多久后切换。">
            <NumberField
              value={config.trigger.dwellMs}
              min={0}
              max={500}
              step={10}
              suffix="ms"
              onChange={(value) => update({ trigger: { dwellMs: value } })}
            />
          </Row>
          <Row label="重复触发间隔">
            <NumberField
              value={config.trigger.cooldownMs}
              min={200}
              max={2000}
              step={50}
              suffix="ms"
              onChange={(value) => update({ trigger: { cooldownMs: value } })}
            />
          </Row>
          <Row label="切换后移开光标" hint="将光标移出触发区域，避免连续切换。">
            <Toggle
              checked={config.trigger.restoreCursor}
              onChange={(value) => update({ trigger: { restoreCursor: value } })}
            />
          </Row>
          <Row label="光标移动距离">
            <NumberField
              value={config.trigger.restoreOffsetPx}
              min={8}
              max={200}
              step={4}
              suffix="px"
              onChange={(value) => update({ trigger: { restoreOffsetPx: value } })}
            />
          </Row>
          <Row label="检测间隔" hint="间隔越短，响应越快，耗电也越多。">
            <NumberField
              value={config.trigger.pollMs}
              min={20}
              max={100}
              step={10}
              suffix="ms"
              onChange={(value) => update({ trigger: { pollMs: value } })}
            />
          </Row>
        </details>
      </Card>
    </div>
  );
}

function AppPicker({
  title,
  hint,
  onPick,
  onClose,
}: {
  title: string;
  hint: string;
  onPick: (app: RunningApp) => void;
  onClose: () => void;
}) {
  const [apps, setApps] = useState<RunningApp[]>([]);
  const [query, setQuery] = useState("");
  const [picking, setPicking] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    void runningApps()
      .then(setApps)
      .catch(() => setApps([]));
  }, []);

  // 父组件每次渲染都会传新的 onPick：放进 ref 里，effect 只跟着 picking 走。
  // 否则设置页每 500ms 的整树重渲染会让这里反复 unlisten / listen 并重复
  // 调用 pick_app（每次都会在 Rust 侧起一个最长 20 秒的轮询线程）。
  const onPickRef = useRef(onPick);
  onPickRef.current = onPick;

  useEffect(() => {
    if (!picking) return;
    let stop: (() => void) | undefined;
    let alive = true;
    void onAppPicked((app) => {
      setPicking(false);
      setError(null);
      onPickRef.current(app);
    }).then((unlisten) => {
      if (alive) {
        stop = unlisten;
      } else {
        unlisten();
      }
    });
    void pickApp().catch((reason) => {
      setPicking(false);
      setError(String(reason));
    });
    return () => {
      alive = false;
      stop?.();
    };
  }, [picking]);

  const needle = query.trim().toLowerCase();
  const filtered = apps.filter((app) =>
    `${app.name} ${app.title}`.toLowerCase().includes(needle),
  );

  return (
    <Dialog title={title} onCancel={onClose}>
        <h2>{title}</h2>
        <p>{hint}</p>
        <input
          data-initial-focus
          aria-label="搜索应用"
          className="search"
          value={query}
          placeholder="搜索进程名或窗口标题…"
          onChange={(event) => setQuery(event.target.value)}
        />
        <div className="app-list">
          {filtered.length === 0 ? (
            <div className="sub">没有匹配的应用</div>
          ) : (
            filtered.map((app) => (
              <button
                key={app.name}
                type="button"
                className="app-item"
                onClick={() => onPick(app)}
              >
                <span className="app-name">{app.name}</span>
                <span className="app-title">{app.title}</span>
              </button>
            ))
          )}
        </div>
        {picking && <p className="sub">现在点一下屏幕上的目标窗口…</p>}
        {error && <p className="sub">{error}</p>}
        <div className="modal-actions">
          <button
            type="button"
            className="btn"
            disabled={picking}
            onClick={() => setPicking(true)}
          >
            拾取窗口
          </button>
          <button type="button" className="btn" onClick={onClose}>
            关闭
          </button>
        </div>
    </Dialog>
  );
}

export function GuardsPage({
  config,
  update,
}: {
  config: Config;
  update: UpdateConfig;
}) {
  const [picker, setPicker] = useState(false);
  const blacklist = config.guard.processBlacklist;

  const openPicker = () => setPicker(true);

  const addApp = (name: string) => {
    if (!blacklist.includes(name)) {
      update({ guard: { processBlacklist: [...blacklist, name] } });
    }
    setPicker(false);
  };

  const removeApp = (name: string) => {
    update({ guard: { processBlacklist: blacklist.filter((entry) => entry !== name) } });
  };

  return (
    <div className="stack">
      <Card title="暂停触发的情形">
        <Row label="鼠标按键按下时" hint="拖拽、框选、拖窗口都不误触">
          <Toggle
            checked={config.guard.skipWhenButtonDown}
            onChange={(value) => update({ guard: { skipWhenButtonDown: value } })}
          />
        </Row>

        <Row label="光标在任务栏上" hint="开始按钮、托盘、显示桌面都不触发">
          <Toggle
            checked={config.guard.excludeTaskbar}
            onChange={(value) => update({ guard: { excludeTaskbar: value } })}
          />
        </Row>
        <Row label="锁屏时">
          <Toggle
            checked={config.guard.skipWhenLocked}
            onChange={(value) => update({ guard: { skipWhenLocked: value } })}
          />
        </Row>
      </Card>

      <Card
        title="排除的应用"
        action={
          <button type="button" className="btn" onClick={openPicker}>
            添加应用
          </button>
        }
      >
        {blacklist.length === 0 ? (
          <p className="sub" style={{ margin: 0 }}>
            这些程序在前台时不触发，比如远程桌面、全屏游戏、模拟器。
          </p>
        ) : (
          <div className="chips">
            {blacklist.map((name) => (
              <span className="chip" key={name}>
                {name}
                <button
                  type="button"
                  aria-label={`移除 ${name}`}
                  onClick={() => removeApp(name)}
                >
                  ×
                </button>
              </span>
            ))}
          </div>
        )}
      </Card>

      {picker && (
        <AppPicker
          title="添加应用"
          hint="点一下加入黑名单，或用「拾取窗口」点屏幕上的程序。"
          onPick={(app) => addApp(app.name)}
          onClose={() => setPicker(false)}
        />
      )}
    </div>
  );
}
