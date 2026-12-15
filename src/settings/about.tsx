import { useState } from "react";
import { ExternalLink, Github, Inbox, Scale, ScrollText } from "lucide-react";
import type { Snapshot } from "../types";
import { copyText, diagnostics, openUrl } from "../api";
import { Card, Row } from "../components/ui";

function formatCheckedAt(ms: number): string {
  const date = new Date(ms);
  const now = new Date();
  const time = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
  if (date.toDateString() === now.toDateString()) return `今天 ${time}`;
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (date.toDateString() === yesterday.toDateString()) return `昨天 ${time}`;
  return `${date.getMonth() + 1}月${date.getDate()}日 ${time}`;
}

type UpdateView = {
  phase: string;
  version: string | null;
  progress: number | null;
  error: string | null;
  notes: string;
  date: string;
  checkedAt: number | null;
};

function UpdateCard({
  state,
  onCheck,
  onDownload,
  onInstall,
}: {
  state: UpdateView;
  onCheck: () => void;
  onDownload: () => void;
  onInstall: () => void;
}) {
  const busy = state.phase === "checking" || state.phase === "downloading";
  const status =
    state.phase === "checking"
      ? "检查中…"
      : state.phase === "current"
        ? state.error
          ? "暂时无法检查更新，请稍后重试"
          : "已是最新版本"
        : state.phase === "available"
          ? `发现新版本 ${state.version}`
          : state.phase === "downloading"
            ? `下载中 ${state.progress ?? 0}%`
            : state.phase === "ready"
              ? `${state.version} 已下载，点击「更新并重启」安装`
              : state.phase === "error"
                ? "更新未完成，请重新检查更新"
                : "";
  const showNotes =
    (state.phase === "available" || state.phase === "ready") && state.notes.trim() !== "";

  return (
    <Card title="更新">
      <Row label="上次检查">
        <span className="sub">
          {state.checkedAt ? formatCheckedAt(state.checkedAt) : "尚未检查"}
        </span>
      </Row>
      {status && (
        <Row label="状态">
          <span
            className={`sub update-state ${state.phase}`}
            title={state.error ?? undefined}
          >
            {status}
          </span>
        </Row>
      )}
      {state.error && <details className="adv-details">
        <summary>查看错误详情</summary>
        <div className="selectable row-error">{state.error}</div>
      </details>}
      <div className="update-actions">
        <button type="button" className="btn" disabled={busy} onClick={onCheck}>
          检查更新
        </button>
        {state.phase === "available" && (
          <button type="button" className="btn primary" onClick={onDownload}>
            下载 {state.version}
          </button>
        )}
        {state.phase === "ready" && (
          <button type="button" className="btn primary" onClick={onInstall}>
            更新并重启
          </button>
        )}
      </div>
      {state.phase === "downloading" && (
        <div className="update-bar" role="progressbar" aria-label="下载更新" aria-valuenow={state.progress ?? undefined}>
          <i style={{ width: `${state.progress ?? 0}%` }} />
        </div>
      )}
      {showNotes && (
        <div className="release-notes">
          <div className="release-notes-head">
            更新内容{state.date ? ` · ${state.date}` : ""}
          </div>
          <pre>{state.notes}</pre>
        </div>
      )}
    </Card>
  );
}
const PHASE_LABEL: Record<string, string> = {
  idle: "空闲",
  armed: "待触发（光标已在触发区）",
  disarmed: "已触发，等待离开触发区",
};

const GUARD_LABEL: Record<string, string> = {
  "": "无",
  locked: "锁屏",
  button: "按着鼠标键",

  taskbar: "光标在任务栏上",
  blacklist: "当前应用已排除",
  paused: "已暂停",
  disabled: "总开关关闭",
};

const LINKS = [
  { label: "GitHub 项目", url: "https://github.com/punwong/hexbench", icon: <Github size={15} /> },
  {
    label: "问题反馈",
    url: "https://github.com/punwong/hexbench/issues",
    icon: <Inbox size={15} />,
  },
  {
    label: "更新日志",
    url: "https://github.com/punwong/hexbench/blob/main/docs/CHANGELOG.md",
    icon: <ScrollText size={15} />,
  },
  {
    label: "MIT 许可证",
    url: "https://github.com/punwong/hexbench/blob/main/LICENSE",
    icon: <Scale size={15} />,
  },
] as const;

export function AboutPage({
  snap,
  updateState,
  onCheck,
  onDownload,
  onInstall,
}: {
  snap: Snapshot;
  updateState: UpdateView;
  onCheck: () => void;
  onDownload: () => void;
  onInstall: () => void;
}) {
  const [copyState, setCopyState] = useState("");

  return (
    <div className="stack">
      <div className="about-brand">
        <span className="about-mark" aria-hidden="true" />
        <div>
          <div className="about-name">HexBench</div>
          <div className="sub">版本 v{snap.version}</div>
        </div>
      </div>

      <UpdateCard
        state={updateState}
        onCheck={onCheck}
        onDownload={onDownload}
        onInstall={onInstall}
      />

      <Card title="链接">
        <div className="link-list">
          {LINKS.map((link) => (
            <button
              type="button"
              key={link.url}
              className="link-row"
              onClick={() => void openUrl(link.url)}
            >
              {link.icon}
              <span>{link.label}</span>
              <ExternalLink size={13} className="link-glyph" />
            </button>
          ))}
        </div>
        <div className="footnote">
          项目名与图标不在 MIT 授权范围内；衍生分发请改名换图标。
        </div>
      </Card>

      <Card title="反馈">
        <div className="sub" style={{ marginBottom: 4 }}>
          反馈问题时可附上诊断信息。发送前请检查内容。
        </div>
        <details className="adv-details">
          <summary>诊断信息</summary>
          <dl className="kv">
            <dt>引擎状态</dt>
            <dd>{PHASE_LABEL[snap.enginePhase] ?? snap.enginePhase}</dd>
            <dt>鼠标所在的触发区</dt>
            <dd>{snap.hit ? `${snap.hit.side === "left" ? "左" : "右"}边缘 · 第 ${snap.hit.monitor + 1} 块屏` : "无"}</dd>
            <dt>暂停切换的原因</dt>
            <dd>{GUARD_LABEL[snap.guard ?? ""] ?? (snap.guard ?? "无")}</dd>
            <dt>检测次数</dt>
            <dd>{snap.stats.ticks}</dd>
            <dt>触发次数</dt>
            <dd>{snap.stats.fires}</dd>
            <dt>快捷键发送失败次数</dt>
            <dd>{snap.stats.failures}</dd>
          </dl>
          <div className="adv-actions">
            <button
              type="button"
              className="btn"
              onClick={() => {
                void (async () => {
                  try {
                    await copyText(await diagnostics());
                    setCopyState("诊断信息已复制");
                  } catch (reason) {
                    setCopyState(`复制失败：${String(reason)}`);
                  }
                })();
              }}
            >
              复制诊断信息
            </button>
            {copyState && <span className="sub">{copyState}</span>}
          </div>
        </details>
      </Card>
    </div>
  );
}

/** 热键按工具分组：每个工具一组，工具页里不再重复配置。 */
