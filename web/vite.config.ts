import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";

/** pdf.js loads these at run time by URL: image decoders for scans, CMaps, and standard fonts. */
const PDFJS_DIRECTORIES = ["wasm", "cmaps", "standard_fonts"] as const;
const PDFJS_ROOT = "node_modules/pdfjs-dist";

/** Serves pdf.js's runtime files under `/pdfjs/` in dev and copies them into the build. */
function pdfjsAssets(): Plugin {
  return {
    name: "lysilogy-pdfjs-assets",
    configureServer(server) {
      server.middlewares.use("/pdfjs", (request, response, next) => {
        const parts = (request.url ?? "").split("?")[0].split("/").filter(Boolean);
        const [directory, file] = parts;
        if (parts.length !== 2 || !PDFJS_DIRECTORIES.some((known) => known === directory)
          || !readdirSync(join(PDFJS_ROOT, directory)).includes(file)) {
          next();
          return;
        }
        if (file.endsWith(".wasm")) response.setHeader("Content-Type", "application/wasm");
        response.end(readFileSync(join(PDFJS_ROOT, directory, file)));
      });
    },
    generateBundle() {
      for (const directory of PDFJS_DIRECTORIES) {
        for (const file of readdirSync(join(PDFJS_ROOT, directory))) {
          this.emitFile({ type: "asset", fileName: `pdfjs/${directory}/${file}`, source: readFileSync(join(PDFJS_ROOT, directory, file)) });
        }
      }
    },
  };
}

export default defineConfig({
  plugins: [react(), pdfjsAssets()],
  server: {
    port: 7319,
    strictPort: true,
    proxy: {
      "/api": "http://127.0.0.1:7320",
    },
  },
});
