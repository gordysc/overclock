import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig, lazyPlugins } from "vite-plus";

/** Vite+ configuration for the desktop frontend: build, dev server, lint, format and tests. */
export default defineConfig({
  fmt: {
    // Specta generates this file, and `cargo test` compares it byte for byte.
    ignorePatterns: ["src/features/shared/protocol/client-bindings.ts"],
  },
  lint: {
    plugins: ["eslint", "typescript", "unicorn", "oxc", "import", "react", "jsx-a11y", "vitest"],
    categories: {
      correctness: "error",
      suspicious: "error",
    },
    rules: {
      "react/rules-of-hooks": "error",
      "react/exhaustive-deps": "error",
      "react/react-in-jsx-scope": "off",
      "import/no-unassigned-import": [
        "error",
        {
          allow: ["**/*.css"],
        },
      ],
      "vite-plus/prefer-vite-plus-imports": "error",
    },
    ignorePatterns: ["dist", "src-tauri"],
    options: {
      // `vp check` type-checks only when both options are on.
      typeAware: true,
      typeCheck: true,
    },
    jsPlugins: [
      {
        name: "vite-plus",
        specifier: "vite-plus/oxlint-plugin",
      },
    ],
  },
  plugins: lazyPlugins(() => [react(), tailwindcss()]),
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
