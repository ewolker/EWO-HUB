import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri 2 expects a fixed dev port; strictPort makes failures loud instead of
// silently drifting to another port (which would break the IPC handshake).
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**", "**/plugins/**", "**/docs/**"],
    },
  },
  envPrefix: ["VITE_", "TAURI_"],
  build: {
    target: "chrome110",
    // Vite 8 minifies with the bundled Oxc transformer; esbuild is not a
    // dependency of this project.
    minify: true,
    sourcemap: false,
    chunkSizeWarningLimit: 900,
    rollupOptions: {
      output: {
        // Keep the vendor split explicit: the module UI renderer is loaded on
        // demand and must not be part of the initial payload.
        manualChunks(id) {
          if (id.includes("node_modules")) return "vendor";
          return undefined;
        },
      },
    },
  },
});
