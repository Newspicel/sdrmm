import babel from "@rolldown/plugin-babel";
import tailwindcss from "@tailwindcss/vite";
import react, { reactCompilerPreset } from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

/** Tests that mount components or hooks run in a DOM; every other test runs in plain Node. */
const DOM_TESTS = "src/**/*.dom.test.{ts,tsx}";

export default defineConfig({
  plugins: [react(), babel({ presets: [reactCompilerPreset()] }), tailwindcss()],
  server: { proxy: { "/api": { target: "http://127.0.0.1:8080", ws: true } } },
  build: {
    chunkSizeWarningLimit: 1500,
    rolldownOptions: {
      input: { main: "index.html", apiDocs: "api-docs.html" },
      output: {
        codeSplitting: {
          groups: [
            { name: "maplibre", test: /node_modules\/maplibre-gl\// },
            { name: "flow", test: /node_modules\/@xyflow\// },
            { name: "react", test: /node_modules\/(react|react-dom|scheduler)\// },
          ],
        },
      },
    },
  },
  test: {
    exclude: ["e2e/**", "node_modules/**", "dist/**"],
    setupFiles: ["./vitest.setup.ts"],
    projects: [
      { extends: true, test: { name: "node", exclude: [DOM_TESTS] } },
      {
        extends: true,
        test: {
          name: "dom",
          environment: "happy-dom",
          unstubGlobals: true,
          include: [DOM_TESTS],
          setupFiles: ["./vitest.dom.setup.ts"],
        },
      },
    ],
  },
});
