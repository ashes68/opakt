import { defineConfig } from "vite";

export default defineConfig({
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
  // Standard backdrop-filter is placed after its -webkit- alias in style.css
  // so prefixed-property deduplication keeps the standard property last.

  build: {
    target: "es2022",
  },
});