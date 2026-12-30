import { copyFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import babel from "@rolldown/plugin-babel";
import tailwindcss from "@tailwindcss/vite";
import react, { reactCompilerPreset } from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

const path = (relative: string) => fileURLToPath(new URL(relative, import.meta.url));
const OUT = path("../dist/cps");

/** Shared memory between the page and its worker needs both. */
const headers = {
  "Cross-Origin-Opener-Policy": "same-origin",
  "Cross-Origin-Embedder-Policy": "require-corp",
};

const hostHeaders: Plugin = {
  name: "sdrmm-cps-headers",
  apply: "build",
  closeBundle: () => copyFileSync(path("cps/_headers"), `${OUT}/_headers`),
};

export default defineConfig({
  root: path("cps"),
  publicDir: path("public"),
  plugins: [react(), babel({ presets: [reactCompilerPreset()] }), tailwindcss(), hostHeaders],
  /** The dev server asks for the entry above its root as `/src`. */
  resolve: { alias: [{ find: /^\/src\//, replacement: `${path("src")}/` }] },
  worker: { format: "es" },
  server: { headers, fs: { allow: [path(".")] } },
  preview: { headers },
  build: { outDir: OUT, emptyOutDir: true, chunkSizeWarningLimit: 1500 },
});
