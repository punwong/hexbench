// Run with node scripts/gen-app-icons.mjs. The UI also uses this unpadded SVG.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const cli = createRequire(import.meta.url).resolve("@tauri-apps/cli/tauri.js");
const output = join(root, "target", "app-icons");
mkdirSync(output, { recursive: true });
const source = readFileSync(join(root, "src", "hexbench.svg"), "utf8");
const [x, y, w, h] = source.match(/viewBox="([^"]+)"/)[1].split(" ").map(Number);
const shape = source.match(/<svg[^>]*>([\s\S]*)<\/svg>/)[1];

// Render every bitmap from the vector. Small Windows icons get a tighter
// optical margin so a 16px tray slot still has a readable black stroke.
function render(scale, ...sizes) {
  const side = Math.max(w, h) * scale;
  const svg = join(output, "icon.svg");
  writeFileSync(svg, `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${side} ${side}" width="1024" height="1024">
  <rect width="${side}" height="${side}" rx="${side * 0.22}" fill="#fff"/>
  <g transform="translate(${(side - w) / 2 - x} ${(side - h) / 2 - y})">${shape}</g>
</svg>`);
  const args = sizes.flatMap(size => ["-p", String(size)]);
  execFileSync(process.execPath, [cli, "icon", svg, "-o", output, ...args], { cwd: root, stdio: "inherit" });
}

const icons = join(root, "src-tauri", "icons");
const png = size => join(output, `${size}x${size}.png`);
render(1.5);
render(1.5, 1024, 128, 256);
render(1.25, 28, 30, 32, 36, 40, 42, 48, 56, 60, 64, 72, 80, 96);
render(1.2, 16, 20, 24);
copyFileSync(png(1024), join(root, "icon-src.png"));
for (const file of ["32x32.png", "64x64.png", "128x128.png", "128x128@2x.png", "icon.png", "icon.icns", "StoreLogo.png"]) {
  copyFileSync(join(output, file), join(icons, file));
}
for (const size of [30, 44, 71, 89, 107, 142, 150, 284, 310]) {
  const name = `Square${size}x${size}Logo.png`;
  copyFileSync(join(output, name), join(icons, name));
}

// Windows looks up ICO frames by size. Tauri's default window icon uses
// the first frame unconditionally, so give it a high-resolution fallback.
const sizes = [64, 16, 20, 24, 28, 30, 32, 36, 40, 42, 48, 56, 60, 72, 80, 96, 128, 256];
const directory = Buffer.alloc(6 + 16 * sizes.length);
directory.writeUInt16LE(1, 2);
directory.writeUInt16LE(sizes.length, 4);
let offset = directory.length;
const frames = sizes.map((size, index) => {
  const data = readFileSync(png(size));
  const entry = 6 + 16 * index;
  directory[entry] = directory[entry + 1] = size % 256;
  directory.writeUInt16LE(1, entry + 4);
  directory.writeUInt16LE(32, entry + 6);
  directory.writeUInt32LE(data.length, entry + 8);
  directory.writeUInt32LE(offset, entry + 12);
  offset += data.length;
  return data;
});
writeFileSync(join(icons, "icon.ico"), Buffer.concat([directory, ...frames]));
