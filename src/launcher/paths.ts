export function normalize(path: string): string {
  return path.replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
}

export function isInside(child: string, parent: string): boolean {
  if (!parent) return false;
  const a = normalize(child);
  const b = normalize(parent);
  return a === b || a.startsWith(`${b}\\`);
}

export function parentOf(path: string): string {
  const trimmed = path.replace(/\\+$/, "");
  const cut = trimmed.lastIndexOf("\\");
  if (cut <= 2) return trimmed;
  return trimmed.slice(0, cut);
}

/** 取所在目录、统一小写；盘根下的文件也算同一层（`parentOf` 在盘根时返回自身）。 */
export function folderOf(path: string): string {
  const trimmed = path.replace(/\\+$/, "");
  const cut = trimmed.lastIndexOf("\\");
  return (cut < 0 ? trimmed : trimmed.slice(0, cut)).toLowerCase();
}
