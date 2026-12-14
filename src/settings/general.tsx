import { useEffect, useState } from "react";
import type { CacheInfo } from "../api";
import type { Config, Snapshot } from "../types";
import {
  cacheClear,
  cacheStats,
  openPath,
  syncPull,
  syncPush,
  syncSave,
  syncTest,
} from "../api";
import { Card, ConfirmDialog, EmptyState, Row, Segmented, Toggle } from "../components/ui";
import type { UpdateConfig } from "./changes";
import { formatBytes } from "./common";

function SyncCard({ config }: { config: Config }) {
  const [url, setUrl] = useState(config.sync.url);
  const [user, setUser] = useState(config.sync.username);
  const [pass, setPass] = useState("");
  const [status, setStatus] = useState("");
  const [failure, setFailure] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  // 上传 / 拉取都是一键覆盖：先问一句，并写明会覆盖哪一边。
  const [ask, setAsk] = useState<null | "push" | "pull">(null);

  useEffect(() => {
    setUrl(config.sync.url);
    setUser(config.sync.username);
  }, [config.sync.url, config.sync.username]);

  const run = async (label: string, action: () => Promise<string | void>) => {
    setBusy(true);
    setFailure([]);
    setStatus(`${label}…`);
    try {
      const message = await action();
      setStatus(typeof message === "string" ? message : `${label}成功`);
    } catch (reason) {
      setStatus("");
      setFailure(String(reason).split("\n"));
    } finally {
      setBusy(false);
    }
  };

  const remember = () => syncSave(url, user, pass, true);

  return (
    <Card title="配置同步（WebDAV）">
      <p className="sub" style={{ marginTop: 0 }}>
        请使用可信的 HTTPS 地址。服务器会收到认证凭据。同步文件包含用户名、地址、路径和布局，密码字段会清空。
      </p>
      <Row label="地址" hint="填写已有的 WebDAV 目录地址。">
        <input aria-label="WebDAV 地址"
          className="phrase-text"
          value={url}
          placeholder="https://…/hexbench/"
          onChange={(event) => setUrl(event.target.value)}
        />
      </Row>
      <Row label="用户名">
        <input aria-label="WebDAV 用户名"
          className="phrase-text"
          value={user}
          onChange={(event) => setUser(event.target.value)}
        />
      </Row>
      <Row label="密码">
        <input aria-label="WebDAV 密码"
          className="phrase-text"
          type="password"
          value={pass}
          placeholder={config.sync.password ? "已保存，留空不修改" : ""}
          onChange={(event) => setPass(event.target.value)}
        />
      </Row>
      <div style={{ display: "flex", gap: 8, marginTop: 12, flexWrap: "wrap" }}>
        <button
          type="button"
          className="btn"
          disabled={busy}
          onClick={() => run("测试", () => syncTest(url, user, pass))}
        >
          测试连接
        </button>
        <button
          type="button"
          className="btn"
          disabled={busy}
          onClick={() => setAsk("push")}
        >
          上传配置
        </button>
        <button
          type="button"
          className="btn"
          disabled={busy}
          onClick={() => setAsk("pull")}
        >
          拉取配置
        </button>
        <button
          type="button"
          className="btn"
          disabled={busy}
          onClick={() => run("保存", remember)}
        >
          保存
        </button>
      </div>
      {status && <p className="sub" role="status" style={{ marginBottom: 0 }}>{status}</p>}
      {failure.length > 0 && <div className="sync-error" role="alert">
        {failure[0]}
        {failure.length > 1 && <details>
          <summary>查看错误详情</summary>
          <code className="selectable">{failure.slice(1).join("\n")}</code>
        </details>}
      </div>}
      <ConfirmDialog
        open={ask !== null}
        title={ask === "pull" ? "用云端配置覆盖本机？" : "用本机配置覆盖云端？"}
        confirmLabel={ask === "pull" ? "覆盖本机" : "覆盖云端"}
        onCancel={() => setAsk(null)}
        onConfirm={() => {
          const mode = ask;
          setAsk(null);
          if (mode === "pull") {
            void run("拉取", async () => (await remember(), await syncPull()));
          } else if (mode === "push") {
            void run("上传", async () => (await remember(), await syncPush()));
          }
        }}
      >
        {ask === "pull"
          ? "云端的设置会写进这台电脑，本机现在的设置会被替换。"
          : "云端已有的配置会被这台电脑的设置替换。"}
      </ConfirmDialog>
    </Card>
  );
}

export function GeneralPage({
  config,
  update,
  snap,
  onAutostart,
  onRefresh,
  onOpenFolder,
}: {
  config: Config;
  update: UpdateConfig;
  snap: Snapshot;
  onAutostart: (value: boolean) => void;
  onRefresh: () => void;
  onOpenFolder: () => void;
}) {
  return (
    <div className="stack">
      <Card title="常规">
        <Row label="开机自动启动" hint="登录 Windows 后在系统托盘运行。">
          <Toggle checked={snap.autostart} onChange={onAutostart} />
        </Row>
        <Row label="主题">
          <Segmented
            value={config.ui.theme}
            options={[
              { value: "system", label: "跟随系统" },
              { value: "light", label: "浅色" },
              { value: "dark", label: "深色" },
            ]}
            onChange={(value) => update({ ui: { theme: value } })}
          />
        </Row>
      </Card>

      <Card title="显示器">
        <Row label="当前布局">
          <span className="sub">
            {snap.monitors.map((m) => `${m.w}×${m.h}`).join(" + ") || "—"}
          </span>
        </Row>
        <Row label="刷新显示器布局" hint="连接或断开显示器后，可手动重新检测。">
          <button type="button" className="btn" onClick={onRefresh}>
            刷新
          </button>
        </Row>
      </Card>

      <StorageCard />

      <SyncCard config={config} />

      <Card title="配置文件">
        <div className="mono selectable" style={{ wordBreak: "break-all", color: "var(--muted)" }}>
          {snap.configPath}
        </div>
        <div style={{ marginTop: 12 }}>
          <button type="button" className="btn" onClick={onOpenFolder}>
            打开所在文件夹
          </button>
        </div>
      </Card>
    </div>
  );
}

/// 「通用」里的存储卡片：缩略图等缓存的占用与清理。
function StorageCard() {
  const [items, setItems] = useState<CacheInfo[]>([]);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);

  const load = () => {
    void cacheStats()
      .then(setItems)
      .catch(() => setItems([]));
  };
  useEffect(load, []);

  const total = items.reduce((sum, item) => sum + item.bytes, 0);

  const clear = async () => {
    setBusy(true);
    setNote(null);
    try {
      const freed = await cacheClear();
      setNote(freed > 0 ? `已释放 ${formatBytes(freed)}` : "缓存已经是空的");
      load();
    } catch (error) {
      setNote(String(error));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card title="存储">
      {items.length === 0 ? (
        <EmptyState title="还没有缓存" hint="浏览文件时会在此保存缩略图。" />
      ) : (
        items.map((item) => (
          <Row
            key={item.key}
            label={item.label}
            hint={`${item.hint} · ${formatBytes(item.bytes)}，${item.files} 个文件`}
          >
            <button type="button" className="btn" onClick={() => void openPath(item.path)}>
              打开文件夹
            </button>
          </Row>
        ))
      )}

      <Row label="合计">
        <span className="sub">{formatBytes(total)}</span>
      </Row>

      <div style={{ marginTop: 12, display: "flex", gap: 10, alignItems: "center" }}>
        <button type="button" className="btn" disabled={busy || total === 0} onClick={() => void clear()}>
          {busy ? "清理中…" : "清空缓存"}
        </button>
        <span className="row-hint" style={{ margin: 0 }}>
          {note ?? "删掉不会丢东西，只是下次打开要重新生成"}
        </span>
      </div>
    </Card>
  );
}
