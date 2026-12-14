import { useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { Eye, EyeOff } from "lucide-react";

export function formatBytes(size: number): string {
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(0)} KB`;
  if (size < 1024 * 1024 * 1024) return `${(size / 1024 / 1024).toFixed(1)} MB`;
  return `${(size / 1024 / 1024 / 1024).toFixed(1)} GB`;
}

/// 可拖动排序的行。自己处理鼠标事件，不用 HTML5 拖放：
/// 无边框窗口里更稳，也不依赖系统拖放循环。
export function SortableRows({
  items,
  onReorder,
  trailing,
  showPath = false,
}: {
  showPath?: boolean;
  items: Array<{ key: string; label: string; hint?: string }>;
  onReorder: (from: number, to: number) => void;
  trailing?: (index: number) => ReactNode;
}) {
  const listRef = useRef<HTMLDivElement>(null);
  const [dragging, setDragging] = useState<number | null>(null);
  const [over, setOver] = useState<number | null>(null);
  // 监听器里读不到最新状态，用 ref 兜住。
  const stateRef = useRef<{ from: number | null; to: number | null }>({ from: null, to: null });

  /** 指针纵向落在第几行；落在最后一行下方就算最后一行。 */
  const rowAt = (y: number): number | null => {
    const rows = listRef.current?.querySelectorAll<HTMLElement>(".sortable-row");
    if (!rows || rows.length === 0) return null;
    for (let index = 0; index < rows.length; index += 1) {
      const rect = rows[index].getBoundingClientRect();
      if (y >= rect.top && y <= rect.bottom) return index;
    }
    const last = rows[rows.length - 1].getBoundingClientRect();
    return y > last.bottom ? rows.length - 1 : 0;
  };

  useEffect(() => {
    if (dragging === null) return;

    const onMove = (event: MouseEvent) => {
      const next = rowAt(event.clientY);
      if (next !== null && next !== stateRef.current.to) {
        stateRef.current.to = next;
        setOver(next);
      }
    };
    const onUp = () => {
      const { from, to } = stateRef.current;
      if (from !== null && to !== null && from !== to) onReorder(from, to);
      stateRef.current = { from: null, to: null };
      setDragging(null);
      setOver(null);
    };

    // 把行拖出窗口再松手，mouseup 收不到：窗口一失焦就当作取消，
    // 否则这一行会一直挂着拖动高亮，下一次点击还会带着旧位置误排序。
    const onBlur = () => {
      stateRef.current = { from: null, to: null };
      setDragging(null);
      setOver(null);
    };

    document.addEventListener("mousemove", onMove);
    document.addEventListener("mouseup", onUp);
    window.addEventListener("blur", onBlur);
    return () => {
      document.removeEventListener("mousemove", onMove);
      document.removeEventListener("mouseup", onUp);
      window.removeEventListener("blur", onBlur);
    };
  }, [dragging, onReorder]);

  return (
    <div className="sortable" ref={listRef}>
      {items.map((item, index) => (
        <div
          key={item.key}
          className={`sortable-row${dragging === index ? " dragging" : ""}${
            over === index && dragging !== null && dragging !== index ? " over" : ""
          }`}
          onMouseDown={(event) => {
            if (event.button !== 0) return;
            // 行尾的按钮要能正常点，别被拖拽抢走。
            if ((event.target as HTMLElement).closest("button")) return;
            event.preventDefault();
            stateRef.current = { from: index, to: index };
            setDragging(index);
            setOver(index);
          }}
        >
          <span className="grip" aria-hidden="true">
            ⠿
          </span>
          {showPath ? (
            <span className="sortable-folder" title={item.hint}>
              <span className="sortable-label">{item.label}</span>
              <span className="sub">{item.hint}</span>
            </span>
          ) : (
            <>
              <span className="sortable-label">{item.label}</span>
              {item.hint && <span className="sub">{item.hint}</span>}
            </>
          )}
          <span className="sortable-actions">{trailing?.(index)}</span>
        </div>
      ))}
    </div>
  );
}
/** 眼睛按钮：亮 = 显示，灰 = 隐藏。 */
export function EyeButton({ hidden, onClick }: { hidden: boolean; onClick: () => void }) {
  return (
    <button
      type="button"
      className={`icon-btn${hidden ? " off" : ""}`}
      title={hidden ? "在面板里隐藏：点一下显示" : "在面板里显示：点一下隐藏"}
      onClick={onClick}
    >
      {hidden ? <EyeOff size={16} /> : <Eye size={16} />}
    </button>
  );
}

export function moveItem<T>(list: T[], from: number, to: number): T[] {
  const next = [...list];
  const [moved] = next.splice(from, 1);
  next.splice(to, 0, moved);
  return next;
}

export function folderLabel(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, "");
  const index = Math.max(trimmed.lastIndexOf("\\"), trimmed.lastIndexOf("/"));
  return index >= 0 ? trimmed.slice(index + 1) : trimmed;
}
