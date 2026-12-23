import assert from "node:assert/strict";
import test from "node:test";
import {
  cleanRenameDraft,
  isImeKey,
  renameSelection,
} from "../src/launcher/rename.ts";

const selected = (name, isDir = false) => {
  const { start, end } = renameSelection(name, isDir);
  return name.slice(start, end);
};

test("普通文件只选中最后一个扩展名之前的主名", () => {
  assert.equal(selected("普通文件.txt"), "普通文件");
  assert.equal(selected("多段.名称.txt"), "多段.名称");
  assert.equal(selected("档案.tar.gz"), "档案.tar");
  assert.equal(selected("快捷方式.lnk"), "快捷方式");
  assert.equal(selected("foo..txt"), "foo.");
});

test("文件夹、无扩展名和纯点开头名字按资源管理器全选", () => {
  assert.equal(selected("文件夹.v1", true), "文件夹.v1");
  assert.equal(selected("普通文件夹", true), "普通文件夹");
  assert.equal(selected("无扩展名"), "无扩展名");
  assert.equal(selected(".env"), ".env");
  assert.equal(selected("..设置"), "..设置");
  assert.equal(selected(".env.local"), ".env");
});

test("提交前把换行折成空格并去掉首尾空白", () => {
  assert.equal(cleanRenameDraft("  新\r\n名字  "), "新 名字");
  assert.equal(cleanRenameDraft("\n\t"), "");
});

test("输入法确认键不会被当成改名回车或面板 Esc", () => {
  assert.equal(isImeKey(true, { isComposing: false, keyCode: 13 }), true);
  assert.equal(isImeKey(false, { isComposing: true, keyCode: 13 }), true);
  assert.equal(isImeKey(false, { isComposing: false, keyCode: 229 }), true);
  assert.equal(isImeKey(false, { isComposing: false, keyCode: 13 }), false);
});
