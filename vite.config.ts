import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    host: "127.0.0.1",
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**", "**/target/**"] },
  },
  build: {
    target: "chrome120",
    rollupOptions: {
      input: {
        main: "index.html",
        overlay: "overlay.html",
        launcher: "launcher.html",
        keyboard: "keyboard.html",
        "keyboard-icon": "keyboard-icon.html",
        note: "note.html",
        "snap-guides": "snap-guides.html",
        web: "web.html",
      },
    },
  },
});
