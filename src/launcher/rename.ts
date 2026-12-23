export type RenameSelection = {
  start: number;
  end: number;
};

/** 和资源管理器一致：文件夹和无扩展名全选，普通文件只选中最后一个扩展名之前的主名。 */
export function renameSelection(name: string, isDir: boolean): RenameSelection {
  if (isDir) return { start: 0, end: name.length };
  const dot = name.lastIndexOf(".");
  if (dot <= 0) return { start: 0, end: name.length };
  const stem = name.slice(0, dot);
  return { start: 0, end: /[^.]/.test(stem) ? dot : name.length };
}

export function cleanRenameDraft(value: string): string {
  return value.replace(/[\r\n]+/g, " ").trim();
}

/** WebView2 / Chromium 在结束输入法组字时可能把确认键标成 229，不能把它当普通回车。 */
export function isImeKey(
  composing: boolean,
  event: { isComposing?: boolean; keyCode?: number },
): boolean {
  return composing || !!event.isComposing || event.keyCode === 229;
}
