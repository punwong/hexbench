import { createContext, isValidElement, useContext, useEffect, useLayoutEffect, useId, useRef, useState } from "react";
import type { ReactNode } from "react";
import { createPortal } from "react-dom";

const SettingLabel = createContext<string | undefined>(undefined);

export function Dialog({ title, onCancel, children, className = "" }: {
  title: string;
  onCancel: () => void;
  children: ReactNode;
  className?: string;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    dialog.querySelector<HTMLElement>("[data-initial-focus]")?.focus();
    return () => dialog.close();
  }, []);
  return createPortal(
    <dialog ref={ref} aria-label={title} className={`modal ${className}`}
      onCancel={(e) => { e.preventDefault(); onCancel(); }}
      onClick={(e) => {
        if (e.target !== e.currentTarget) return;
        const r = e.currentTarget.getBoundingClientRect();
        if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) onCancel();
      }}>
      {children}
    </dialog>, document.body,
  );
}

export function Card({
  title,
  action,
  children,
}: {
  title?: string;
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="card" data-setting={title}>
      {(title || action) && (
        <div className="card-head">
          {title ? <h2>{title}</h2> : <span />}
          {action}
        </div>
      )}
      {children}
    </section>
  );
}

export function Row({
  label,
  hint,
  children,
}: {
  label: string;
  hint?: string;
  children: ReactNode;
}) {
  const id = useId();
  const simple = isValidElement(children) && children.type === Toggle;
  return (
    <div className={simple ? "row switch-row" : "row"} data-setting={label}
      onClick={simple ? (event) => {
        if ((event.target as HTMLElement).closest("button") || window.getSelection()?.toString()) return;
        event.currentTarget.querySelector<HTMLButtonElement>("button.toggle")?.click();
      } : undefined}>
      <div className="row-copy">
        <div id={id} className="row-label">{label}</div>
        {hint && <div className="row-hint">{hint}</div>}
      </div>
      <SettingLabel.Provider value={id}>
        <div className="row-control" role="group" aria-labelledby={id}>{children}</div>
      </SettingLabel.Provider>
    </div>
  );
}

export function Toggle({
  label,
  checked,
  onChange,
  disabled,
}: {
  label?: string;
  checked: boolean;
  onChange: (value: boolean) => void;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-label={label}
      aria-labelledby={useContext(SettingLabel)}
      aria-checked={checked}
      disabled={disabled}
      className={`toggle ${checked ? "on" : ""}`}
      onClick={() => onChange(!checked)}
    />
  );
}

function navigateTabs(event: React.KeyboardEvent<HTMLDivElement>) {
  const tabs = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
  const current = tabs.indexOf(event.target as HTMLButtonElement);
  if (current < 0 || event.altKey || event.ctrlKey || event.metaKey) return;
  const destinations: Record<string, number> = { ArrowLeft: (current + tabs.length - 1) % tabs.length,
    ArrowRight: (current + 1) % tabs.length, Home: 0, End: tabs.length - 1 };
  const index = destinations[event.key];
  if (index === undefined || !tabs[index]) return;
  event.preventDefault();
  tabs[index].focus();
  tabs[index].click();
}

export function Segmented<T extends string>({
  value,
  options,
  onChange,
}: {
  value: T;
  options: readonly { value: T; label: string }[];
  onChange: (value: T) => void;
}) {
  return (
    <div className="seg" role="tablist" aria-labelledby={useContext(SettingLabel)} onKeyDown={navigateTabs}>
      {options.map((option) => (
        <button
          type="button"
          key={option.value}
          role="tab"
          tabIndex={option.value === value ? 0 : -1}
          aria-selected={option.value === value}
          className={option.value === value ? "active" : ""}
          onClick={() => onChange(option.value)}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}

export function Tabs<T extends string>({
  value,
  options,
  onChange,
}: {
  value: T;
  options: readonly { value: T; label: string }[];
  onChange: (value: T) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);

  // 标签栏吸顶时切换标签：把新内容顶到标签栏下面，否则会停在
  // 上一个标签滚到的位置，直接从半截开始。吸顶后量不到标签栏的
  // 原位，所以先临时滚回顶部量一次再定位（同一帧内，不会闪）。
  useEffect(() => {
    const el = ref.current;
    const main = el?.closest(".main") as HTMLElement | null;
    if (!el || !main) return;
    const stickyTop = parseFloat(getComputedStyle(el).top) || 0;
    const mainTop = main.getBoundingClientRect().top;
    if (el.getBoundingClientRect().top - mainTop > stickyTop + 0.5) return;
    main.scrollTop = 0;
    const natural = el.getBoundingClientRect().top - mainTop;
    main.scrollTop = Math.max(0, natural - stickyTop);
  }, [value]);

  return (
    <div className="tabs" role="tablist" aria-label="设置分组" ref={ref} onKeyDown={navigateTabs}>
      {options.map((option) => (
        <button
          type="button"
          key={option.value}
          role="tab"
          tabIndex={option.value === value ? 0 : -1}
          aria-selected={option.value === value}
          className={`tab ${option.value === value ? "active" : ""}`}
          onClick={() => onChange(option.value)}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}

export function Slider({
  value,
  min,
  max,
  step,
  onChange,
  format,
}: {
  value: number;
  min: number;
  max: number;
  step: number;
  onChange: (value: number) => void;
  format: (value: number) => string;
}) {
  return (
    <>
      <input
        type="range"
        aria-labelledby={useContext(SettingLabel)}
        aria-valuetext={format(value)}
        min={min}
        max={max}
        step={step}
        value={value}
        onChange={(event) => onChange(Number(event.target.value))}
      />
      <span className="value">{format(value)}</span>
    </>
  );
}

/// 精确数值：滑杆调不准的毫秒、像素用这个直接输。
export function NumberField({
  value,
  min,
  max,
  step = 1,
  suffix,
  onChange,
}: {
  value: number;
  min: number;
  max: number;
  step?: number;
  suffix?: string;
  onChange: (value: number) => void;
}) {
  const [text, setText] = useState(String(value));

  // 外部改了值（换了显示器、恢复默认）才同步，正在输入时不动。
  useEffect(() => {
    setText((current) => (Number(current) === value ? current : String(value)));
  }, [value]);

  const commit = (raw: string) => {
    const parsed = Number(raw);
    if (raw.trim() === "" || !Number.isFinite(parsed)) {
      setText(String(value));
      return;
    }
    const clamped = Math.min(max, Math.max(min, Math.round(parsed)));
    setText(String(clamped));
    if (clamped !== value) onChange(clamped);
  };

  return (
    <span className="number-field">
      <input
        type="number"
        aria-labelledby={useContext(SettingLabel)}
        inputMode="numeric"
        min={min}
        max={max}
        step={step}
        value={text}
        onChange={(event) => {
          const raw = event.target.value;
          setText(raw);
          const parsed = Number(raw);
          // 输入过程中只在范围内就写回，超出范围留到失焦再夹紧。
          if (raw !== "" && Number.isFinite(parsed) && parsed >= min && parsed <= max) {
            if (parsed !== value) onChange(parsed);
          }
        }}
        onBlur={(event) => commit(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter") event.currentTarget.blur();
        }}
      />
      {suffix && <span className="number-suffix">{suffix}</span>}
    </span>
  );
}

/// 空列表统一长这样：图标、一句说明，可选一个动作。
export function EmptyState({
  icon,
  title,
  hint,
  action,
}: {
  icon?: ReactNode;
  title: string;
  hint?: string;
  action?: ReactNode;
}) {
  return (
    <div className="empty-state">
      {icon && <div className="empty-state-icon">{icon}</div>}
      <div className="empty-state-title">{title}</div>
      {hint && <div className="empty-state-hint">{hint}</div>}
      {action && <div className="empty-state-action">{action}</div>}
    </div>
  );
}

/// 危险操作的确认。系统 confirm 不能给删除按钮上红，也挡不住误点。
export function ConfirmDialog({
  open,
  title,
  children,
  confirmLabel = "删除",
  cancelLabel = "取消",
  danger = true,
  confirmDisabled = false,
  onConfirm,
  onCancel,
}: {
  open: boolean;
  title: string;
  children: ReactNode;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
  confirmDisabled?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  if (!open) return null;
  return (
    <Dialog title={title} onCancel={onCancel}>
      <h2>{title}</h2>
      <div className="confirm-body">{children}</div>
      <div className="modal-actions">
        <button data-initial-focus type="button" className="btn" onClick={onCancel}>
          {cancelLabel}
        </button>
        <button type="button" className={`btn ${danger ? "danger" : "primary"}`} disabled={confirmDisabled} onClick={onConfirm}>
          {confirmLabel}
        </button>
      </div>
    </Dialog>
  );
}
