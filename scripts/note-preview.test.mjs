import assert from "node:assert/strict";
import test from "node:test";
import { md } from "../src/notes/preview.ts";

for (const name of ["中文图片.png", "截图 1.png", "测试#1.png", "100% 完成.png", "ascii-cyan.png"]) {
  test("local image round trip: " + name, () => {
    const html = md.render("![图](<images/" + name + ">)");
    const src = /src="([^"]+)"/.exec(html)?.[1];
    assert.ok(src);
    const url = new URL(src);
    assert.equal(url.origin, "http://hbnote.localhost");
    assert.equal(decodeURIComponent(url.pathname.slice(1)), name);
  });
}

test("already encoded image path stays single encoded", () => {
  const name = encodeURIComponent("便签 图片.png");
  assert.ok(md.render("![图](images/" + name + ")").includes("http://hbnote.localhost/" + name));
});
