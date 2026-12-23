import assert from "node:assert/strict";
import test from "node:test";
import {
  restoreLocation,
  savedLocation,
} from "../src/launcher/location.ts";

const listing = (overrides = {}) => ({
  allVisible: true,
  categories: [
    { name: "文档", path: "D:\\测试\\文档", hidden: false },
    { name: "项目", path: "D:\\测试\\项目", hidden: false },
  ],
  folders: ["D:\\固定\\资料"],
  notesEnabled: true,
  rememberLocation: true,
  lastKind: "",
  lastBase: "",
  lastLabel: "",
  lastPath: "",
  lastPinned: false,
  ...overrides,
});

const lastLocation = (saved) => ({
  lastKind: saved.kind,
  lastBase: saved.base,
  lastLabel: saved.label,
  lastPath: saved.path,
  lastPinned: saved.pinned,
});

test("保存便签位置时保留 notes 类型并清空目录字段", () => {
  assert.deepEqual(savedLocation({ kind: "notes" }, ""), {
    kind: "notes",
    base: "",
    label: "",
    path: "",
    pinned: false,
  });
});

test("保存分类文件夹与固定文件夹时保留各自字段", () => {
  assert.deepEqual(
    savedLocation(
      { kind: "folder", base: "D:\\测试\\文档", label: "文档" },
      "D:\\测试\\文档\\子目录",
    ),
    {
      kind: "folder",
      base: "D:\\测试\\文档",
      label: "文档",
      path: "D:\\测试\\文档\\子目录",
      pinned: false,
    },
  );
  assert.deepEqual(
    savedLocation(
      { kind: "folder", base: "D:\\固定\\资料", label: "资料", pinned: true },
      "D:\\固定\\资料\\子目录",
    ),
    {
      kind: "folder",
      base: "D:\\固定\\资料",
      label: "资料",
      path: "D:\\固定\\资料\\子目录",
      pinned: true,
    },
  );
});

test("记住位置时恢复到上次停留的便签页", () => {
  assert.deepEqual(
    restoreLocation(listing({ lastKind: "notes" })),
    { scope: { kind: "notes" }, path: "", usePinnedView: false },
  );
});

test("分类文件夹的路径与固定文件夹的视图偏好都能恢复", () => {
  const category = lastLocation(savedLocation(
    { kind: "folder", base: "D:\\测试\\文档", label: "文档" },
    "D:\\测试\\文档\\深层",
  ));
  assert.deepEqual(
    restoreLocation(listing(category)),
    {
      scope: { kind: "folder", base: "D:\\测试\\文档", label: "文档", pinned: false },
      path: "D:\\测试\\文档\\深层",
      usePinnedView: false,
    },
  );

  const pinned = lastLocation(savedLocation(
    { kind: "folder", base: "D:\\固定\\资料", label: "资料", pinned: true },
    "D:\\固定\\资料\\深层",
  ));
  assert.deepEqual(
    restoreLocation(listing(pinned)),
    {
      scope: { kind: "folder", base: "D:\\固定\\资料", label: "资料", pinned: true },
      path: "D:\\固定\\资料\\深层",
      usePinnedView: true,
    },
  );
});

test("从分类或固定文件夹切回便签后，再次呼出恢复便签", () => {
  const notes = lastLocation(savedLocation({ kind: "notes" }, ""));
  assert.deepEqual(
    restoreLocation(listing(notes)),
    { scope: { kind: "notes" }, path: "", usePinnedView: false },
  );
});

test("关闭记住位置时忽略上次便签或文件夹", () => {
  assert.deepEqual(
    restoreLocation(listing({ rememberLocation: false, lastKind: "notes" })),
    { scope: { kind: "all" }, path: "", usePinnedView: false },
  );
  assert.deepEqual(
    restoreLocation(listing({
      rememberLocation: false,
      lastKind: "folder",
      lastBase: "D:\\测试\\文档",
    })),
    { scope: { kind: "all" }, path: "", usePinnedView: false },
  );
});

test("便签功能关闭或目标无效时回退到原默认位置", () => {
  assert.deepEqual(
    restoreLocation(listing({ lastKind: "notes", notesEnabled: false })),
    { scope: { kind: "all" }, path: "", usePinnedView: false },
  );
  assert.deepEqual(
    restoreLocation(listing({ lastKind: "folder", lastBase: "D:\\已不存在" })),
    { scope: { kind: "all" }, path: "", usePinnedView: false },
  );
  assert.deepEqual(
    restoreLocation(listing({
      allVisible: false,
      lastKind: "notes",
      notesEnabled: false,
    })),
    {
      scope: { kind: "folder", base: "D:\\测试\\文档", label: "文档", pinned: false },
      path: "D:\\测试\\文档",
      usePinnedView: false,
    },
  );
});

test("首次呼出及界面全部隐藏时保持现有回退顺序", () => {
  assert.deepEqual(
    restoreLocation(listing()),
    { scope: { kind: "all" }, path: "", usePinnedView: false },
  );
  assert.deepEqual(
    restoreLocation(listing({
      allVisible: false,
      categories: [
        { name: "隐藏", path: "D:\\测试\\隐藏", hidden: true },
        { name: "文档", path: "D:\\测试\\文档", hidden: false },
      ],
    })),
    {
      scope: { kind: "folder", base: "D:\\测试\\文档", label: "文档", pinned: false },
      path: "D:\\测试\\文档",
      usePinnedView: false,
    },
  );
  assert.deepEqual(
    restoreLocation(listing({
      allVisible: false,
      categories: [{ name: "隐藏", path: "D:\\测试\\隐藏", hidden: true }],
    })),
    {
      scope: { kind: "folder", base: "D:\\固定\\资料", label: "资料", pinned: true },
      path: "D:\\固定\\资料",
      usePinnedView: true,
    },
  );
});

test("分类与固定文件夹同路径时仍按上次那一行恢复", () => {
  const shared = "D:\\测试\\文档";
  const sharedListing = listing({ categories: [{ name: "文档", path: shared, hidden: false }], folders: [shared] });
  assert.equal(
    restoreLocation({ ...sharedListing, lastKind: "folder", lastBase: shared, lastPinned: false })
      .scope.pinned,
    false,
  );
  assert.equal(
    restoreLocation({ ...sharedListing, lastKind: "folder", lastBase: shared, lastPinned: true })
      .scope.pinned,
    true,
  );
});
