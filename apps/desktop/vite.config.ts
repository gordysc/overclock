import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

/** Vite and Vitest configuration for the desktop frontend. */
export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    // Read the `@features` alias from tsconfig.json, so that it is defined once.
    tsconfigPaths: true,
  },
  clearScreen: false,
  server: {
    // tauri.conf.json points devUrl at this port.
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
