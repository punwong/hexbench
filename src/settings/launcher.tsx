import { launcherTabs, type LauncherTab } from "./navigation";
import { useEffect, useState } from "react";
import type { LauncherCategoryInfo } from "../api";
import type { Config } from "../types";
import {
  launcherCategoryList,
  deleteSelectedNotes,
  noteNames,
  notesDefaultFolder,
  notesOpenFolder,
  siteTitle,
  pickFolder,
} from "../api";
import {
  Card,
  ConfirmDialog,
  EmptyState,
  Row,
  Segmented,
  Slider,
  Tabs,
  Toggle,
} from "../components/ui";
import type { UpdateConfig } from "./changes";
import { SortableRows, EyeButton, moveItem, folderLabel } from "./common";

/**
 * 快捷面板：一个键呼出的面板。设置分成三块，对应三个标签：
 *   分类 —— 根目录下的每个子文件夹对应一个分类。；
 *   固定文件夹 —— 另外钉住的几个普通文件夹；
 *   内置网页 —— 网页窗口顶栏上的那些站点。
 */
export function LauncherPage({
  config,
  update,
  tab,
  onTabChange,
}: {
  config: Config;
  update: UpdateConfig;
  tab: LauncherTab;
  onTabChange: (tab: LauncherTab) => void;
}) {
  const root = config.launcher.root;
  const webOn = config.launcher.webEnabled !== false;
  const folders = config.launcher.folders ?? [];
  const hidden = config.launcher.hiddenCategories ?? [];
  const [categories, setCategories] = useState<LauncherCategoryInfo[]>([]);
  // 「清空」不可撤销：根目录和固定文件夹各问一句。
  const [askClear, setAskClear] = useState<null | "root" | "folders">(null);

  // 根目录变了就重新读一遍分类（后端已经按配置顺序排好）。
  useEffect(() => {
    let alive = true;
    void launcherCategoryList(root)
      .then((list) => alive && setCategories(list))
      .catch(() => alive && setCategories([]));
    return () => {
      alive = false;
    };
  }, [root]);

  const chooseRoot = async () => {
    const picked = await pickFolder();
    if (picked) update({ launcher: { root: picked } });
  };

  /** 显示 / 隐藏某一项（分类名，或 __root__）。 */
  const toggleHidden = (name: string) => {
    const next = hidden.includes(name)
      ? hidden.filter((entry) => entry !== name)
      : [...hidden, name];
    update({ launcher: { hiddenCategories: next } });
  };

  const addFolder = async () => {
    const picked = await pickFolder();
    if (!picked || folders.includes(picked)) return;
    update({ launcher: { folders: [...folders, picked] } });
  };

  // ---- 收藏 ----
  const [selection, setSelection] = useState<{ folder: string; names: string[] } | null>(null);
  const [chosen, setChosen] = useState<string[]>([]);
  const [clearing, setClearing] = useState(false);
  const [notesNote, setNotesNote] = useState<string | null>(null);

  // 配置留空时实际用的是默认目录。别在 folder 变化后回读后端解析的路径：
  // 保存有 300 ms 防抖，回读常赶在落盘前，改完目录这一栏还显示旧的。自定义
  // 目录直接显示配置值，只有留空时才需要这个与配置无关的默认目录。
  const [defaultNotesPath, setDefaultNotesPath] = useState("");
  useEffect(() => {
    let alive = true;
    void notesDefaultFolder()
      .then((path) => {
        if (alive) setDefaultNotesPath(path);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, []);
  const notesPath = config.notes.folder || defaultNotesPath;

  const chooseNotesFolder = async () => {
    const picked = await pickFolder();
    if (picked) update({ notes: { folder: picked } });
  };

  const clearNotes = async () => {
    if (!selection || !chosen.length) return;
    setSelection(null);
    setClearing(true);
    try {
      const count = await deleteSelectedNotes(selection.folder, chosen);
      setNotesNote("已将 " + count + " 条便签移至回收站，附件已保留。");
    } catch (error) {
      setNotesNote(String(error));
    } finally {
      setClearing(false);
    }
  };

  return (
    <div className="stack">
      <Card>
        <Row label="启用快捷面板" hint="关闭后，快捷键也将停用。">
          <Toggle
            checked={config.launcher.enabled}
            onChange={(value) => update({ launcher: { enabled: value } })}
          />
        </Row>
      </Card>
      <Tabs value={tab} onChange={onTabChange} options={launcherTabs} />

      {tab === "layout" ? (
        <Card title="位置与大小">
          <Row label="打开位置">
            <Segmented value={config.launcher.followCursor ? "cursor" : "center"}
              options={[{ value: "cursor", label: "鼠标附近" }, { value: "center", label: "屏幕中央" }]}
              onChange={value => update({ launcher: { followCursor: value === "cursor" } })} />
          </Row>
          <Row label="面板宽度" hint="占工作区宽度">
            <Slider
              value={config.launcher.widthPercent}
              min={25}
              max={80}
              step={1}
              onChange={(value) => update({ launcher: { widthPercent: value } })}
              format={(value) => `${value}%`}
            />
          </Row>
          <Row label="面板高度" hint="占工作区高度">
            <Slider
              value={config.launcher.heightPercent}
              min={30}
              max={80}
              step={1}
              onChange={(value) => update({ launcher: { heightPercent: value } })}
              format={(value) => `${value}%`}
            />
          </Row>
          <Row label="记住调整后的面板大小">
            <Toggle
              checked={config.launcher.panelRememberSize ?? true}
              onChange={(next) => update({ launcher: { panelRememberSize: next } })}
            />
          </Row>
          <Row label="记住浏览位置" hint="下次打开时回到上次浏览的文件夹或便签。">
            <Toggle
              checked={config.launcher.rememberLocation}
              onChange={(value) => update({ launcher: { rememberLocation: value } })}
            />
          </Row>

        </Card>
      ) : tab === "items" ? (
        <Card>
          <Row label="分类目录" hint="每个子文件夹对应一个分类。">
            <div className="hotkey-cell">
              <code title={root}>{root || "未选择"}</code>
              <button type="button" className="btn" onClick={() => void chooseRoot()}>
                {root ? "更换文件夹…" : "选择文件夹…"}
              </button>
              <button
                type="button"
                className="btn"
                disabled={!root}
                onClick={() => setAskClear("root")}
              >
                解除关联…
              </button>
            </div>
          </Row>

          {root && (
            <div style={{ marginTop: 16 }}>
              <div className="row-hint" style={{ marginBottom: 8 }}>
                拖动调整顺序，点击眼睛图标控制显示。
              </div>

              {/* 「全部」：固定在第一条，只能显示 / 隐藏 */}
              <div className="sortable-row" style={{ cursor: "default" }}>
                <span className="grip" style={{ opacity: 0.25, cursor: "default" }}>
                  ⠿
                </span>
                <span className="sortable-label">全部</span>
                <span className="sortable-actions">
                  <EyeButton
                    hidden={hidden.includes("__all__")}
                    onClick={() => toggleHidden("__all__")}
                  />
                </span>
              </div>

              <div style={{ height: 6 }} />

              {categories.length === 0 ? (
                <EmptyState
                  title="还没有分类"
                  hint="在分类目录中新建子文件夹即可。"
                />
              ) : (
                <SortableRows
                  items={categories.map((category) => ({
                    key: category.path,
                    label: category.name,
                    hint: `${category.count} 项`,
                  }))}
                  onReorder={(from, to) => {
                    const next = moveItem(categories, from, to);
                    setCategories(next);
                    update({
                      launcher: { categoryOrder: next.map((category) => category.name) },
                    });
                  }}
                  trailing={(index) => (
                    <EyeButton
                      // 用配置里的 hidden 列表，不用分类快照：快照只在根目录变化时
                      // 重读，点了眼睛之后它还是旧值，图标会一直不更新。
                      hidden={hidden.includes(categories[index].name)}
                      onClick={() => toggleHidden(categories[index].name)}
                    />
                  )}
                />
              )}
            </div>
          )}
        </Card>
      ) : tab === "sites" ? (
        <Card>
          <Row label="启用内置网页">
            <Toggle
              checked={webOn}
              onChange={(value) => update({ launcher: { webEnabled: value } })}
            />
          </Row>

          {/* 关掉网页窗口后，下面这些尺寸 / 跟随选项都不生效：整块置灰，
              别让它们看起来还能调。 */}
          <fieldset className="fieldset" disabled={!webOn}>
            {!webOn && (
              <p className="sub fieldset-note">启用内置网页后，这些选项才会生效。</p>
            )}
          <Row label="网页窗口宽度" hint="按工作区宽度计算。并排空间不足时，网页会暂时缩窄。">
            <Slider
              value={config.launcher.siteWidthPercent ?? 24}
              min={10}
              max={90}
              step={1}
              onChange={(value) => update({ launcher: { siteWidthPercent: value } })}
              format={(value) => `${value}%`}
            />
          </Row>
          <Row label="网页窗口高度" hint="占工作区高度，可以比面板高">
            <Slider
              value={config.launcher.siteHeightPercent ?? 85}
              min={20}
              max={100}
              step={1}
              onChange={(value) => update({ launcher: { siteHeightPercent: value } })}
              format={(value) => `${value}%`}
            />
          </Row>

          <Row label="跟随快捷面板" hint="打开时紧靠面板右侧，优先于记住的位置和大小。">
            <Toggle
              checked={config.launcher.siteFollowPanel ?? false}
              onChange={(value) => update({ launcher: { siteFollowPanel: value } })}
            />
          </Row>

          <Row label="记住位置和大小" hint="保留手动调整的位置和大小。更改停靠侧后重新定位。">
            <Toggle
              disabled={config.launcher.siteFollowPanel}
              checked={config.launcher.siteRememberPosition ?? true}
              onChange={(value) => update({ launcher: { siteRememberPosition: value } })}
            />
          </Row>

          {(config.launcher.siteFollowPanel ?? false) ? null : (
            <Row label="停靠位置">
              <Segmented
                value={config.launcher.siteSide ?? "right"}
                onChange={(value) => update({ launcher: { siteSide: value } })}
                options={[
                  { value: "left", label: "左侧" },
                  { value: "right", label: "右侧" },
                ]}
              />
            </Row>
          )}

          <Row label="收起后保留网页" hint="设为 0 秒，收起面板时立即关闭网页。">
            <Slider
              value={config.launcher.siteKeepAliveSecs ?? 90}
              min={0}
              max={300}
              step={10}
              onChange={(value) => update({ launcher: { siteKeepAliveSecs: value } })}
              format={(value) => (value === 0 ? "立刻关闭" : `${value} 秒`)}
            />
          </Row>

          {(config.launcher.sites ?? []).length === 0 && (
            <EmptyState
              title="还没有网址"
              hint="添加后从面板里直接打开。"
            />
          )}

          {(config.launcher.sites ?? []).map((entry, index) => (
            <div key={index} className="sortable-row" style={{ cursor: "default" }}>
              <input
                className="side-input"
                style={{ width: 110 }}
                aria-label={`网站 ${index + 1} 名称`}
                value={entry.name}
                placeholder="名称"
                onChange={(event) =>
                  update({
                    launcher: {
                      sites: (config.launcher.sites ?? []).map((item, i) =>
                        i === index ? { ...item, name: event.target.value } : item,
                      ),
                    },
                  })
                }
              />
              <input
                className="side-input"
                style={{ flex: 1 }}
                aria-label={`网站 ${index + 1} 地址`}
                value={entry.url}
                placeholder="https://chatgpt.com"
                onChange={(event) =>
                  update({
                    launcher: {
                      sites: (config.launcher.sites ?? []).map((item, i) =>
                        i === index ? { ...item, url: event.target.value } : item,
                      ),
                    },
                  })
                }
                onBlur={() => {
                  const raw = entry.url.trim();
                  if (!raw) return;
                  // 只打 `bing.com` 也认：补上协议再存，省得后面报「网址不对」。
                  const normalized = raw.includes("://") ? raw : `https://${raw}`;
                  const patched = (config.launcher.sites ?? []).map((item, i) =>
                    i === index ? { ...item, url: normalized } : item,
                  );
                  if (normalized !== raw) update({ launcher: { sites: patched } });
                  // 名字空着就顺手抓一下标题；抓到之后照样能改。
                  if (entry.name.trim()) return;
                  void siteTitle(normalized).then((title) => {
                    if (!title) return;
                    // 按地址找这一行，别拿发请求时的旧数组整份写回去：
                    // 抓标题这一两秒里，别的行可能已经增删、改名、换顺序。
                    update((current) => {
                      const sites = current.launcher.sites ?? [];
                      const target = sites.findIndex(
                        (item) => item.url === normalized && !item.name.trim(),
                      );
                      if (target < 0) return null;
                      return {
                        launcher: {
                          sites: sites.map((item, i) =>
                            i === target ? { ...item, name: title } : item,
                          ),
                        },
                      };
                    });
                  });
                }}
              />
              <span className="sortable-actions">
                <button
                  type="button"
                  className="btn"
                  disabled={index === 0}
                  title="上移"
                  onClick={() =>
                    update({
                      launcher: { sites: moveItem(config.launcher.sites ?? [], index, index - 1) },
                    })
                  }
                >
                  ↑
                </button>
                <button
                  type="button"
                  className="btn"
                  disabled={index === (config.launcher.sites ?? []).length - 1}
                  title="下移"
                  onClick={() =>
                    update({
                      launcher: { sites: moveItem(config.launcher.sites ?? [], index, index + 1) },
                    })
                  }
                >
                  ↓
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() =>
                    update({
                      launcher: {
                        sites: (config.launcher.sites ?? []).filter((_, i) => i !== index),
                      },
                    })
                  }
                >
                  移除
                </button>
              </span>
            </div>
          ))}

          <div style={{ marginTop: 12 }}>
            <button
              type="button"
              className="btn"
              onClick={() =>
                update({
                  launcher: { sites: [...(config.launcher.sites ?? []), { name: "", url: "" }] },
                })
              }
            >
              添加网址
            </button>
          </div>
          </fieldset>
        </Card>
      ) : tab === "notes" ? (
        <Card>
          <Row label="启用便签" hint="在快捷面板左侧显示便签入口。">
            <Toggle
              checked={config.notes.enabled !== false}
              onChange={(value) => update({ notes: { enabled: value } })}
            />
          </Row>
          <Row
            label="保存位置"
            hint="更改位置后会显示新文件夹中的便签，原有文件不会移动。"
          >
            <div className="hotkey-cell">
              <code title={notesPath}>{notesPath || "文档\\HexBench 收藏"}</code>
              <button
                type="button"
                className="btn"
                onClick={() => void chooseNotesFolder()}
              >
                更改位置…
              </button>
              <button
                type="button"
                className="btn"
                onClick={() =>
                  void notesOpenFolder().catch((error) => setNotesNote(String(error)))
                }
              >
                打开文件夹
              </button>
              <button
                type="button"
                className="btn"
                disabled={!config.notes.folder}
                title="恢复默认保存位置"
                onClick={() => update({ notes: { folder: "" } })}
              >
                恢复默认位置
              </button>
            </div>
          </Row>
          <Row label="输入后自动回车" hint="在文字末尾额外按一次回车。即使关闭，正文中的换行仍会按回车，可能直接发送聊天消息。">
            <Toggle
              checked={config.notes.sendEnter}
              onChange={(value) => update({ notes: { sendEnter: value } })}
            />
          </Row>
          <Row label="批量删除便签" hint="选中的便签文件会移至回收站，图片和其他附件会保留。">
            <button
              type="button"
              className="btn"
              disabled={clearing || !notesPath}
              onClick={() => {
                setChosen([]);
                setNotesNote(null);
                void noteNames()
                  .then((names) => setSelection({ folder: notesPath, names }))
                  .catch((error) => setNotesNote(String(error)));
              }}
            >
              {clearing ? "处理中…" : "选择便签…"}
            </button>
          </Row>
          {notesNote && <div className="row-hint">{notesNote}</div>}
          <ConfirmDialog
            open={selection !== null}
            title="选择要删除的便签"
            confirmLabel={chosen.length ? "将 " + chosen.length + " 项移至回收站" : "移至回收站"}
            confirmDisabled={!chosen.length || clearing}
            onCancel={() => setSelection(null)}
            onConfirm={() => chosen.length ? void clearNotes() : setSelection(null)}
          >
            <p style={{ overflowWrap: "anywhere" }}>{selection?.folder}</p>
            列表中可能有其他软件创建的 .md 文件。请核对后再移至回收站。
            <div style={{ maxHeight: "35vh", overflow: "auto", marginTop: 12 }}>
              {!selection?.names.length && "目录中没有便签"}
              {selection?.names.map((id) => (
                <label key={id} style={{ display: "block", overflowWrap: "anywhere", padding: 4 }}>
                  <input type="checkbox" checked={chosen.includes(id)}
                    onChange={(event) => setChosen(event.target.checked
                      ? [...chosen, id] : chosen.filter((name) => name !== id))} /> {id}
                </label>
              ))}
            </div>
          </ConfirmDialog>
        </Card>
      ) : (
        <Card>
          {folders.length === 0 ? (
            <EmptyState
              title="还没有固定文件夹"
              hint="常用的文件夹会固定显示在面板里。"
            />
          ) : (
            <SortableRows
              showPath
              items={folders.map((folder) => ({
                key: folder,
                label: folderLabel(folder),
                hint: folder,
              }))}
              onReorder={(from, to) =>
                update({ launcher: { folders: moveItem(folders, from, to) } })
              }
              trailing={(index) => (
                <button
                  type="button"
                  className="btn"
                  onClick={() =>
                    update({ launcher: { folders: folders.filter((_, i) => i !== index) } })
                  }
                >
                  取消固定
                </button>
              )}
            />
          )}

          <div style={{ marginTop: 12, display: "flex", gap: 8 }}>
            <button type="button" className="btn" onClick={() => void addFolder()}>
              添加文件夹
            </button>
            {folders.length > 0 && (
              <button
                type="button"
                className="btn"
                onClick={() => setAskClear("folders")}
              >
                全部取消固定…
              </button>
            )}
          </div>
        </Card>
      )}
      <ConfirmDialog
        open={askClear !== null}
        title={askClear === "root" ? "解除与分类目录的关联？" : "取消固定所有文件夹？"}
        confirmLabel={askClear === "root" ? "解除关联" : "全部取消固定"}
        danger={false}
        onCancel={() => setAskClear(null)}
        onConfirm={() => {
          const mode = askClear;
          setAskClear(null);
          if (mode === "root") update({ launcher: { root: "", categoryOrder: [] } });
          if (mode === "folders") update({ launcher: { folders: [] } });
        }}
      >
        {askClear === "root"
          ? "面板将清除这些分类及其排序。磁盘上的文件和文件夹会保留。"
          : "仅从面板移除这些入口，磁盘上的文件夹会保留。"}
      </ConfirmDialog>
    </div>
  );
}
