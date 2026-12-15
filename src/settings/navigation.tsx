import { useRef, useState } from "react";
import { ArrowUpRight, Search } from "lucide-react";
import { Dialog } from "../components/ui";

export const pages = {
  overview: "概览", launcher: "快捷面板", edge: "边缘切换", desktop: "桌面格子",
  keyboard: "虚拟键盘", hotkeys: "快捷键", gestures: "鼠标手势", general: "通用", about: "关于与更新",
};
export type Page = keyof typeof pages;
export const launcherTabs = [
  { value: "layout", label: "布局" }, { value: "items", label: "分类" },
  { value: "folders", label: "固定文件夹" }, { value: "sites", label: "内置网页" },
  { value: "notes", label: "便签" },
] as const;
export const edgeTabs = [
  { value: "trigger", label: "触发区域" }, { value: "guards", label: "防误触" },
  { value: "profiles", label: "显示器方案" },
] as const;
export type LauncherTab = typeof launcherTabs[number]["value"];
export type EdgeTab = typeof edgeTabs[number]["value"];
export type Destination = { title: string; target?: string; keywords?: string } & (
  { page: "launcher"; tab: LauncherTab } |
  { page: "edge"; tab: EdgeTab } |
  { page: Exclude<Page, "launcher" | "edge">; tab?: never }
);

const entries: Destination[] = [
  { page: "hotkeys", title: "全局快捷键", keywords: "热键 呼出 暂停 快捷面板 虚拟键盘" },
  { page: "launcher", tab: "notes", title: "便签保存位置", target: "保存位置", keywords: "笔记 路径 文件夹 目录 收藏 更改位置 恢复默认位置" },
  { page: "desktop", title: "收纳盒与自动整理", target: "格子管理", keywords: "文件夹 整理规则 新建格子 分类 预览结果 立即整理 按规则移入收纳盒 扩展名 后缀 文件大小 未修改" },
  { page: "general", title: "主题", keywords: "外观 深色 暗色 浅色 跟随系统" },
  { page: "keyboard", title: "显示悬浮图标", keywords: "悬浮球 胶囊 开关" },
  { page: "general", title: "配置同步（WebDAV）", keywords: "备份 云端 密码 下载 上传 拉取配置 恢复设置 连接" },
  { page: "launcher", tab: "layout", title: "打开位置", keywords: "呼出 布局 鼠标 居中" },
  { page: "launcher", tab: "layout", title: "面板宽度", keywords: "尺寸 大小" },
  { page: "launcher", tab: "layout", title: "面板高度", keywords: "尺寸 大小" },
  { page: "launcher", tab: "layout", title: "记住调整后的面板大小", keywords: "大小 尺寸" },
  { page: "launcher", tab: "layout", title: "记住浏览位置", keywords: "上次目录" },
  { page: "launcher", tab: "items", title: "分类目录", keywords: "根目录 排序 隐藏 文件夹 解除关联 移除目录" },
  { page: "launcher", tab: "folders", title: "固定文件夹", keywords: "常用 添加 移除 取消固定" },
  { page: "launcher", tab: "sites", title: "内置网页", target: "启用内置网页", keywords: "网址 网站 标签 页签 浏览器 添加" },
  { page: "launcher", tab: "sites", title: "网页窗口宽度", keywords: "尺寸 大小" },
  { page: "launcher", tab: "sites", title: "网页窗口高度", keywords: "尺寸 大小" },
  { page: "launcher", tab: "sites", title: "跟随快捷面板", keywords: "停靠 记住位置" },
  { page: "launcher", tab: "sites", title: "收起后保留网页", keywords: "保活 超时 秒 关闭" },
  { page: "launcher", tab: "notes", title: "输入后自动回车", keywords: "便签 发送后自动回车 输入文字 输入并回车" },
  { page: "launcher", tab: "notes", title: "批量删除便签", keywords: "清空 笔记" },
  { page: "edge", tab: "trigger", title: "触发区域", keywords: "边缘桌面 预览 上下 左右 四角 比例" },
  { page: "edge", tab: "trigger", title: "边缘停留时间", keywords: "触发等待时间 阈值 延迟 灵敏度" },
  { page: "edge", tab: "trigger", title: "两次切换的最短间隔", keywords: "重复触发间隔 冷却 时间" },
  { page: "edge", tab: "trigger", title: "切换后移开光标", keywords: "回位 距离 鼠标 内推" },
  { page: "edge", tab: "trigger", title: "检测间隔", keywords: "轮询 耗电" },
  { page: "edge", tab: "guards", title: "防误触", target: "以下情况不切换桌面", keywords: "任务栏 锁屏 按下 拖拽 禁用" },
  { page: "edge", tab: "guards", title: "排除的应用", keywords: "黑名单 进程 添加应用 拾取窗口 从屏幕选择" },
  { page: "edge", tab: "profiles", title: "显示器方案", keywords: "多屏 副屏 竖屏 串流 布局 自动切换" },
  { page: "desktop", title: "移动时吸附", keywords: "对齐 网格 参考线" },
  { page: "desktop", title: "按 Win+D 时保持可见", keywords: "显示桌面" },
  { page: "desktop", title: "双击桌面隐藏图标和格子", keywords: "全部收起 空白处 恢复" },
  { page: "desktop", title: "不透明度", keywords: "外观 背景 透明度 模糊 磨砂" },
  { page: "keyboard", title: "启用虚拟键盘", keywords: "显示键盘 收起键盘 切换键盘" },
  { page: "keyboard", title: "键盘大小", keywords: "宽度 比例" },
  { page: "keyboard", title: "显示数字小键盘", keywords: "数字区" },
  { page: "keyboard", title: "组合键方案", keywords: "宏 录制 回放 清空录制 删除方案" },
  { page: "keyboard", title: "呼出快捷键", keywords: "热键" },
  { page: "gestures", title: "鼠标手势", target: "启用手势", keywords: "左滑 右滑 前进 后退 方向 触发距离 轨迹" },
  { page: "general", title: "开机自动启动", keywords: "自启 开机启动 托盘" },
  { page: "general", title: "显示器", keywords: "布局 刷新" },
  { page: "general", title: "存储", keywords: "空间 清理 缓存 缩略图" },
  { page: "general", title: "配置文件", keywords: "路径 文件夹 打开目录" },
  { page: "about", title: "更新", keywords: "版本 检查 下载 安装" },
  { page: "about", title: "反馈", keywords: "诊断 日志 报错 GitHub" },
  { page: "overview", title: "工具概览", keywords: "启用 关闭 开关" },
];

export function SettingsSearch({ onPick, onCancel }: {
  onPick: (item: Destination) => void;
  onCancel: () => void;
}) {
  const resultList = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const words = query.trim().toLowerCase().split(/\s+/);
  const results = query.trim() ? entries.filter(item => {
    const group = [...launcherTabs, ...edgeTabs].find(x => x.value === item.tab)?.label ?? "";
    const haystack = [item.title, pages[item.page], group, item.keywords].join(" ").toLowerCase();
    return words.every(word => haystack.includes(word));
  }).sort((a,b) => Number(b.title.includes(query.trim())) - Number(a.title.includes(query.trim()))) : entries.slice(0, 6);
  return (
    <Dialog title="搜索设置" className="finder" onCancel={onCancel}>
      <div className="finder-head">
        <Search size={18} />
        <input data-initial-focus role="combobox" aria-label="搜索设置" aria-expanded="true"
          aria-controls="setting-results" aria-autocomplete="list"
          aria-activedescendant={results.length ? "result-" + active : undefined}
          placeholder="搜索设置，如「透明度」「便签」" value={query}
          onChange={e => { setQuery(e.target.value); setActive(0); resultList.current?.scrollTo(0, 0); }}
          onKeyDown={e => {
            if (e.nativeEvent.isComposing || !results.length) return;
            if (e.key === "Enter") { e.preventDefault(); onPick(results[active]); }
            if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
            e.preventDefault();
            const next = (active + (e.key === "ArrowDown" ? 1 : -1) + results.length) % results.length;
            setActive(next);
            document.getElementById("result-" + next)?.scrollIntoView({ block: "nearest" });
          }} />
        <kbd>Esc</kbd>
      </div>
      <div className="finder-caption" aria-live="polite">{query.trim() ? results.length + " 项结果" : "常用设置"}</div>
      <div ref={resultList} role="listbox" aria-label="搜索结果" id="setting-results">
        {results.map((item,i) =>
          <button type="button" key={item.page + item.title} tabIndex={-1} id={"result-" + i}
            role="option" aria-selected={active === i} onMouseDown={e => e.preventDefault()}
            onMouseMove={() => setActive(i)} onClick={() => onPick(item)}>
            <span>{item.title}</span><small>{pages[item.page]}</small><ArrowUpRight size={15}/>
          </button>)}
      </div>
      {!results.length && <p>没有匹配的设置。试试「快捷键」或「缓存」。</p>}
    </Dialog>
  );
}
