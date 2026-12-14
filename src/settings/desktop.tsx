import { useEffect, useRef, useState } from "react";
import {
  FolderOpen,
  Inbox,
  LayoutGrid,
  List,
  Lock,
  LockOpen,
  Plus,
  SlidersHorizontal,
  Trash2,
} from "lucide-react";
import type { Config, FenceRule, FenceSettings, MonitorDto } from "../types";
import type { FenceBoxInfo, KnownFolders } from "../api";
import {
  fenceBoxInfo,
  fenceCreate,
  fenceCreateBox,
  fenceDelete,
  fenceKnownFolders,
  fenceRulePreview,
  fenceRuleRun,
  fenceSetAppearance,
  fenceUpdate,
  openPath,
  pickFolder,
} from "../api";
import { Card, ConfirmDialog, EmptyState, Row, Slider, Toggle } from "../components/ui";
import type { UpdateConfig } from "./changes";
import { formatBytes, EyeButton, folderLabel } from "./common";

/// 整理规则的编辑器：文字框失焦才保存，开关 / 增删立刻保存。
/// 后端会给新规则补 id，回来的是同一份内容，所以直接按规则数组整份提交。
function FenceRulesEditor({ fence }: { fence: FenceSettings }) {
  const [draft, setDraft] = useState<FenceRule[]>(fence.rules ?? []);
  const [known, setKnown] = useState<KnownFolders | null>(null);
  const [preview, setPreview] = useState<{ total: number; names: string[] } | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // 上一次和后端对齐过的内容：别的设置触发的 config 刷新不该把正在敲的字冲掉。
  const savedRef = useRef(JSON.stringify(fence.rules ?? []));

  useEffect(() => {
    const incoming = JSON.stringify(fence.rules ?? []);
    if (incoming !== savedRef.current) {
      savedRef.current = incoming;
      setDraft(fence.rules ?? []);
    }
  }, [fence.rules]);

  useEffect(() => {
    void fenceKnownFolders().then(setKnown).catch(() => undefined);
  }, []);

  const save = (next: FenceRule[]) => {
    setDraft(next);
    setNote(null);
    // 这份就是接下来会从 config 回来的内容：先记下，保存期间别的设置触发
    // 刷新时就不会把用户正在敲的字换回旧的。
    savedRef.current = JSON.stringify(next);
    void fenceUpdate(fence.id, { rules: next }).catch((problem) => setNote(String(problem)));
  };

  const patch = (index: number, change: Partial<FenceRule>) => {
    setDraft((current) =>
      current.map((rule, at) => (at === index ? { ...rule, ...change } : rule)),
    );
  };

  const without = (index: number) => draft.filter((_, at) => at !== index);

  const addSource = (index: number, source: string | null | undefined) => {
    const rule = draft[index];
    if (!source || !rule || rule.sources.includes(source)) return;
    save(
      draft.map((item, at) =>
        at === index ? { ...item, sources: [...item.sources, source] } : item,
      ),
    );
  };

  const pickSource = async (index: number) => {
    const picked = await pickFolder();
    addSource(index, picked);
  };

  const addRule = () => {
    const rule: FenceRule = {
      id: `r${Date.now().toString(36)}`,
      name: "新规则",
      enabled: true,
      exts: [],
      nameContains: "",
      minMb: 0,
      maxMb: 0,
      olderThanDays: 0,
      // 新规则先不挂来源：一条没有任何条件的规则配上下载目录，
      // 下一次下载就会把整个目录扫进来。来源由用户明确加。
      sources: [],
      subdir: "",
    };
    save([...draft, rule]);
  };

  const runPreview = async () => {
    setBusy(true);
    setNote(null);
    try {
      const matches = await fenceRulePreview(fence.id);
      setPreview({
        total: matches.length,
        names: matches.slice(0, 8).map((match) => match.name),
      });
    } catch (problem) {
      setNote(String(problem));
    } finally {
      setBusy(false);
    }
  };

  const runNow = async () => {
    setBusy(true);
    setNote(null);
    try {
      const result = await fenceRuleRun(fence.id);
      setPreview(null);
      setNote(
        result.moved > 0
          ? `已收进 ${result.moved} 项（匹配 ${result.matched} 项）`
          : "没有可整理的文件",
      );
    } catch (problem) {
      setNote(String(problem));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="rule-editor">
      <p className="sub" style={{ marginTop: 0 }}>
        来源目录的文件按规则收进盒子；每次整理算一步撤销（Ctrl+Z）。
      </p>
      <Row label="自动整理" hint="来源目录一有变化就按规则收；关掉只能手动点「立即整理」">
        <Toggle
          checked={fence.rulesAuto}
          onChange={(value) => void fenceUpdate(fence.id, { rulesAuto: value })}
        />
      </Row>
      {draft.length === 0 && (
        <div className="row-hint">
          还没有规则，现在就是普通收纳盒。
        </div>
      )}
      {draft.map((rule, index) => (
        <div className="rule-card" key={rule.id || index}>
          <div className="rule-head">
            <Toggle
              checked={rule.enabled}
              onChange={(value) =>
                save(draft.map((item, at) => (at === index ? { ...item, enabled: value } : item)))
              }
            />
            <input
              className="side-input"
              style={{ flex: 1 }}
              value={rule.name}
              placeholder="规则名（也是默认子目录名）"
              onChange={(event) => patch(index, { name: event.target.value })}
              onBlur={() => save(draft)}
            />
            <button
              type="button"
              className="icon-btn danger"
              title="删除这条规则"
              onClick={() => save(without(index))}
            >
              <Trash2 size={14} />
            </button>
          </div>
          <div className="rule-grid">
            <label>
              后缀
              <input
                className="side-input"
                value={rule.exts.join(", ")}
                placeholder="png, jpg（空 = 不限）"
                onChange={(event) =>
                  patch(index, {
                    exts: event.target.value
                      .split(/[,，\s]+/)
                      .map((ext) => ext.trim())
                      .filter(Boolean),
                  })
                }
                onBlur={() => save(draft)}
              />
            </label>
            <label>
              名称包含
              <input
                className="side-input"
                value={rule.nameContains}
                placeholder="可选"
                onChange={(event) => patch(index, { nameContains: event.target.value })}
                onBlur={() => save(draft)}
              />
            </label>
            <label>
              大于（MB）
              <input
                className="side-input"
                type="number"
                min={0}
                value={rule.minMb}
                onChange={(event) => patch(index, { minMb: Number(event.target.value) || 0 })}
                onBlur={() => save(draft)}
              />
            </label>
            <label>
              小于（MB）
              <input
                className="side-input"
                type="number"
                min={0}
                value={rule.maxMb}
                onChange={(event) => patch(index, { maxMb: Number(event.target.value) || 0 })}
                onBlur={() => save(draft)}
              />
            </label>
            <label>
              早于（天）
              <input
                className="side-input"
                type="number"
                min={0}
                value={rule.olderThanDays}
                onChange={(event) =>
                  patch(index, { olderThanDays: Number(event.target.value) || 0 })
                }
                onBlur={() => save(draft)}
              />
            </label>
            <label>
              收进子目录
              <input
                className="side-input"
                value={rule.subdir}
                placeholder="可选，例如 图片"
                onChange={(event) => patch(index, { subdir: event.target.value })}
                onBlur={() => save(draft)}
              />
            </label>
          </div>
          <div className="rule-sources">
            <span className="row-label">来源</span>
            {rule.sources.length === 0 && (
              <span className="row-hint">还没有来源，这条规则不会收任何文件</span>
            )}
            {rule.sources.map((source) => (
              <span className="chip" key={source} title={source}>
                <span>{source}</span>
                <button
                  type="button"
                  title="移除这个来源"
                  onClick={() =>
                    save(
                      draft.map((item, at) =>
                        at === index
                          ? { ...item, sources: item.sources.filter((one) => one !== source) }
                          : item,
                      ),
                    )
                  }
                >
                  ×
                </button>
              </span>
            ))}
            {known?.desktop && !rule.sources.includes(known.desktop) && (
              <button type="button" className="btn" onClick={() => addSource(index, known.desktop)}>
                桌面
              </button>
            )}
            {known?.downloads && !rule.sources.includes(known.downloads) && (
              <button
                type="button"
                className="btn"
                onClick={() => addSource(index, known.downloads)}
              >
                下载
              </button>
            )}
            <button type="button" className="btn" onClick={() => void pickSource(index)}>
              选文件夹…
            </button>
            {rule.sources.length > 0 &&
              rule.exts.length === 0 &&
              !rule.nameContains.trim() &&
              rule.minMb === 0 &&
              rule.maxMb === 0 &&
              rule.olderThanDays === 0 && (
                <span className="row-hint">
                  没有条件：这些来源里的所有文件都会被收进来
                </span>
              )}
          </div>
        </div>
      ))}
      <div className="rule-actions">
        <button type="button" className="btn" onClick={addRule}>
          <Plus size={14} style={{ marginRight: 4, verticalAlign: "-2px" }} />
          添加规则
        </button>
        <button
          type="button"
          className="btn"
          disabled={busy || draft.length === 0}
          onClick={() => void runPreview()}
        >
          预览
        </button>
        <button
          type="button"
          className="btn primary"
          disabled={busy || draft.length === 0}
          onClick={() => void runNow()}
        >
          立即整理
        </button>
      </div>
      {preview && (
        <div className="row-hint">
          匹配 {preview.total} 项
          {preview.total > 0
            ? `：${preview.names.join("、")}${preview.total > preview.names.length ? " …" : ""}`
            : ""}
        </div>
      )}
      {note && <div className="row-hint">{note}</div>}
    </div>
  );
}

/// 设置页里的「手势」：快捷面板文件区的右键滑动。
/// 桌面格子：总开关 + 格子列表。增删改走专属命令，其余设置走 save_config。
/** 格子摆在哪：屏幕用「主屏 / 屏 2」，尺寸换成像素，原始设备名只放 tooltip。 */
function fencePlacement(fence: FenceSettings, monitors: MonitorDto[]) {
  const monitor =
    monitors.find((item) => item.device === fence.monitor) ??
    monitors.find((item) => item.primary) ??
    null;
  const name = monitor ? (monitor.primary ? "主屏" : `屏 ${monitor.index + 1}`) : "屏幕";
  const pxW = monitor ? Math.round(monitor.workW * fence.w) : null;
  const pxH = monitor ? Math.round(monitor.workH * fence.h) : null;
  const corner = `${fence.x < 0.5 ? "左" : "右"}${fence.y < 0.5 ? "上" : "下"}`;
  const parts = [name];
  if (pxW && pxH) parts.push(`${pxW} × ${pxH}`);
  parts.push(corner);
  return {
    label: parts.join(" · "),
    title: `${fence.monitor || "默认屏幕"} · 宽 ${Math.round(fence.w * 100)}% × 高 ${Math.round(fence.h * 100)}%`,
  };
}

export function DesktopPage({
  config,
  update,
  monitors,
}: {
  config: Config;
  update: UpdateConfig;
  monitors: MonitorDto[];
}) {
  const desktop = config.desktop;
  const fences = desktop.fences ?? [];
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // 哪一格的整理规则展开着（同一时间只开一个）。
  const [openRules, setOpenRules] = useState<string | null>(null);
  // 删除收纳盒前问文件怎么处理；普通格子 / 空收纳盒直接确认删掉。
  const [deleting, setDeleting] = useState<{
    fence: FenceSettings;
    info: FenceBoxInfo;
  } | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<FenceSettings | null>(null);

  // 外观滑块要跟手：先改本地值，停手 220ms 再写配置、通知所有格子换色。
  const [opacity, setOpacity] = useState(desktop.opacity);
  const [frosted, setFrosted] = useState(desktop.frosted);
  const pendingAppearance = useRef<{ opacity: number; frosted: boolean } | null>(null);
  const appearanceTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    setOpacity(desktop.opacity);
    setFrosted(desktop.frosted);
  }, [desktop.opacity, desktop.frosted]);

  const applyAppearance = (nextOpacity: number, nextFrosted: boolean) => {
    // 设置页手里这份配置也立刻跟上：拖完滑块紧接着点别的开关时，保存的
    // 不会还是旧的不透明度。
    update({ desktop: { opacity: nextOpacity, frosted: nextFrosted } });
    pendingAppearance.current = { opacity: nextOpacity, frosted: nextFrosted };
    window.clearTimeout(appearanceTimer.current);
    appearanceTimer.current = window.setTimeout(() => {
      const pending = pendingAppearance.current;
      pendingAppearance.current = null;
      if (!pending) return;
      void fenceSetAppearance(pending.opacity, pending.frosted).catch((problem) =>
        setError(String(problem)),
      );
    }, 220);
  };

  // 页关掉时还有没落盘的改动：直接发出去，别让最后一格拖动白调。
  useEffect(
    () => () => {
      window.clearTimeout(appearanceTimer.current);
      const pending = pendingAppearance.current;
      if (pending) {
        void fenceSetAppearance(pending.opacity, pending.frosted).catch(() => undefined);
      }
    },
    [],
  );

  const addFence = async () => {
    const picked = await pickFolder();
    if (!picked) return;
    setBusy(true);
    setError(null);
    try {
      await fenceCreate(picked);
    } catch (problem) {
      setError(String(problem));
    } finally {
      setBusy(false);
    }
  };

  /// 新建收纳盒：幕后目录由后端建，不用选文件夹。
  const addBox = async () => {
    const used = fences.filter((fence) => fence.kind === "bucket").length;
    setBusy(true);
    setError(null);
    try {
      await fenceCreateBox(`收纳盒 ${used + 1}`);
    } catch (problem) {
      setError(String(problem));
    } finally {
      setBusy(false);
    }
  };

  /// 删除入口：收纳盒里有东西时先问文件怎么办，空的 / 普通格子直接删。
  const askDelete = async (fence: FenceSettings) => {
    setError(null);
    if (fence.kind === "bucket") {
      try {
        const info = await fenceBoxInfo(fence.id);
        if (info && (info.items || info.folders || info.skipped)) {
          setDeleting({ fence, info });
          return;
        }
      } catch (problem) {
        setError(String(problem));
        return;
      }
    }
    setConfirmDelete(fence);
  };

  const finishDelete = (mode: "release" | "purge" | "keep") => {
    const target = deleting;
    setDeleting(null);
    if (!target) return;
    void fenceDelete(target.fence.id, mode).catch((problem) => setError(String(problem)));
  };

  return (
    <div className="stack">
      <Card>
        <Row label="开启桌面格子" hint="关掉后桌面上的格子会消失，位置和设置会保留">
          <Toggle
            checked={desktop.enabled}
            onChange={(value) => update({ desktop: { enabled: value } })}
          />
        </Row>
        <Row label="按 Win+D 时保持可见">
          <Toggle
            checked={desktop.keepOnShowDesktop}
            onChange={(value) => update({ desktop: { keepOnShowDesktop: value } })}
          />
        </Row>
        <Row label="移动时吸附" hint="按住 Alt 拖动可临时暂停；对齐时显示参考线">
          <Toggle
            checked={desktop.snap}
            onChange={(value) => update({ desktop: { snap: value } })}
          />
        </Row>
        <Row label="吸附到 8px 网格" hint="不贴边时也按网格对齐">
          <Toggle
            checked={desktop.snapGrid}
            onChange={(value) => update({ desktop: { snapGrid: value } })}
          />
        </Row>
        <Row
          label="双击桌面全部收起"
          hint="双击桌面空白处把桌面图标和格子一起收起来，再双击一次恢复；双击图标本身不受影响"
        >
          <Toggle
            checked={desktop.hideIconsOnDoubleClick}
            onChange={(value) => update({ desktop: { hideIconsOnDoubleClick: value } })}
          />
        </Row>
      </Card>

      <Card
        title="格子"
        action={
          <div style={{ display: "flex", gap: 8 }}>
            <button type="button" className="btn" disabled={busy || fences.length >= 8} onClick={() => void addFence()}>
              <FolderOpen size={14} style={{ marginRight: 4, verticalAlign: "-2px" }} />
              添加文件夹格子
            </button>
            <button
              type="button"
              className="btn primary"
              disabled={busy || fences.length >= 8}
              onClick={() => void addBox()}
            >
              <Inbox size={14} style={{ marginRight: 4, verticalAlign: "-2px" }} />
              新建收纳盒
            </button>
          </div>
        }
      >
        {fences.length === 0 ? (
          <EmptyState
            icon={<LayoutGrid size={22} />}
            title="还没有格子"
          />
        ) : (
          <div className="fence-list">
            {fences.map((fence) => {
              const isBox = fence.kind === "bucket";
              const ruleCount = fence.rules?.length ?? 0;
              const place = fencePlacement(fence, monitors);
              return (
                <div className="fence-item" key={fence.id}>
                  <div className="fence-row">
                    <span className="fence-glyph" aria-hidden>
                      {isBox ? <Inbox size={16} /> : <LayoutGrid size={16} />}
                    </span>
                    <span className="fence-text">
                      <span className="fence-name">
                        {fence.title || folderLabel(fence.path)}
                        {isBox && (
                          <span className="fence-badge">收纳盒</span>
                        )}
                        {fence.rolled ? "（卷起）" : ""}
                      </span>
                      <span className="fence-path mono" title={fence.path}>
                        {isBox ? `收纳目录 · ${fence.path}` : fence.path || "没有绑定文件夹"}
                      </span>
                      <span className="row-hint" title={place.title}>
                        {place.label}
                        {fence.zoom !== 100 ? ` · ${fence.zoom}% 缩放` : ""}
                        {fence.locked ? " · 位置已锁定" : ""}
                        {isBox && ruleCount > 0
                          ? ` · ${ruleCount} 条规则${fence.rulesAuto ? "（自动）" : "（手动）"}`
                          : ""}
                      </span>
                    </span>
                    <span className="fence-actions">
                      <button
                        type="button"
                        className="icon-btn"
                        title={fence.view === "list" ? "改成图标视图" : "改成列表视图"}
                        onClick={() =>
                          void fenceUpdate(fence.id, {
                            view: fence.view === "list" ? "grid" : "list",
                          }).catch((problem) => setError(String(problem)))
                        }
                      >
                        {fence.view === "list" ? <LayoutGrid size={16} /> : <List size={16} />}
                      </button>
                      <button
                        type="button"
                        className={`icon-btn${fence.locked ? " active" : ""}`}
                        title={fence.locked ? "解锁位置" : "锁定位置"}
                        onClick={() =>
                          void fenceUpdate(fence.id, { locked: !fence.locked }).catch((problem) =>
                            setError(String(problem)),
                          )
                        }
                      >
                        {fence.locked ? <Lock size={16} /> : <LockOpen size={16} />}
                      </button>
                      <EyeButton
                        hidden={!fence.visible}
                        onClick={() =>
                          void fenceUpdate(fence.id, { visible: !fence.visible }).catch(
                            (problem) => setError(String(problem)),
                          )
                        }
                      />
                      {isBox && (
                        <button
                          type="button"
                          className={`icon-btn${openRules === fence.id ? " active" : ""}`}
                          title="整理规则"
                          onClick={() =>
                            setOpenRules((current) => (current === fence.id ? null : fence.id))
                          }
                        >
                          <SlidersHorizontal size={16} />
                        </button>
                      )}
                      <button
                        type="button"
                        className="icon-btn"
                        title={isBox ? "打开收纳目录" : "在资源管理器中打开"}
                        disabled={!fence.path}
                        onClick={() => void openPath(fence.path)}
                      >
                        <FolderOpen size={16} />
                      </button>
                      <button
                        type="button"
                        className="icon-btn danger"
                        title="删除这个格子"
                        onClick={() => void askDelete(fence)}
                      >
                        <Trash2 size={16} />
                      </button>
                    </span>
                  </div>
                  {isBox && openRules === fence.id && <FenceRulesEditor fence={fence} />}
                </div>
              );
            })}
          </div>
        )}
        <div className="row-hint" style={{ marginTop: 10 }}>
          拖动标题栏移动，双击卷起，Alt+滚轮缩放。
        </div>
        {error && <div className="row-error">{error}</div>}
        {fences.length >= 8 && (
          <div className="row-hint" style={{ marginTop: 8 }}>
            最多 8 个格子。
          </div>
        )}
      </Card>

      <Card title="外观">
        <Row label="不透明度" hint="太低会影响阅读">
          <Slider
            value={opacity}
            min={30}
            max={100}
            step={1}
            onChange={(value) => {
              setOpacity(value);
              applyAppearance(value, frosted);
            }}
            format={(value) => `${value}%`}
          />
        </Row>
        <Row label="磨砂（模糊背景）">
          <Toggle
            checked={frosted}
            onChange={(value) => {
              setFrosted(value);
              applyAppearance(opacity, value);
            }}
          />
        </Row>
        <p className="sub" style={{ marginBottom: 0 }}>
          系统不支持磨砂时，格子会显示为纯色。
        </p>
      </Card>

      {deleting && (
        <div className="modal-backdrop" role="dialog" aria-modal="true" aria-label="删除收纳盒">
          <div className="modal">
            <h2>删除「{deleting.fence.title || "收纳盒"}」？</h2>
            <p>
              包含子目录共 {deleting.info.items} 个文件、{deleting.info.folders} 个文件夹，
              文件大小 {formatBytes(deleting.info.bytes)}。
              {deleting.info.skipped > 0 && (
                <strong>有 {deleting.info.skipped} 处链接或无法读取的项目未计入，实际内容可能更多。</strong>
              )}
              请选择如何处理整个收纳盒的内容。
            </p>
            <div className="modal-actions" style={{ flexWrap: "wrap", justifyContent: "flex-end" }}>
              <button type="button" className="btn" onClick={() => setDeleting(null)}>
                取消
              </button>
              <button type="button" className="btn" onClick={() => finishDelete("keep")}>
                保留文件
              </button>
              <button type="button" className="btn danger" onClick={() => finishDelete("purge")}>
                删到回收站
              </button>
              <button type="button" className="btn primary" onClick={() => finishDelete("release")}>
                移到桌面
              </button>
            </div>
          </div>
        </div>
      )}

      <ConfirmDialog
        open={confirmDelete !== null}
        title={`删除「${
          confirmDelete?.title ||
          (confirmDelete ? folderLabel(confirmDelete.path) : "")
        }」？`}
        onCancel={() => setConfirmDelete(null)}
        onConfirm={() => {
          const target = confirmDelete;
          setConfirmDelete(null);
          if (target) {
            void fenceDelete(target.id).catch((problem) => setError(String(problem)));
          }
        }}
      >
        {confirmDelete?.kind === "bucket"
          ? "收纳盒里的文件会留在收纳目录里，之后也能从那里找回。"
          : "只删掉这个格子，文件夹和里面的文件不受影响。"}
      </ConfirmDialog>
    </div>
  );
}
