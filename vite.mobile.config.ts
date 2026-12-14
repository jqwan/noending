import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Serve only this independent subtree on the private remote origin.
export default defineConfig({
  root: "mobile",
  base: "/mobile/",
  plugins: [react(), {
    name: "mobile-offline-shell",
    enforce: "post",
    generateBundle(_, bundle) {
      const assets = Object.values(bundle).map(file => file.fileName);
      const paths = ["/mobile/", ...assets.filter(name => name !== "index.html").map(name => "/mobile/" + name)];
      const hash = createHash("sha256");
      for (const file of Object.values(bundle)) hash.update(file.type === "asset" ? file.source : file.code);
      for (const name of ["manifest.webmanifest", "icon-180.png", "icon-192.png", "icon-512.png"]) {
        paths.push("/mobile/" + name);
        hash.update(readFileSync("mobile/public/" + name));
      }
      const source = readFileSync("mobile/worker.js", "utf8");
      const version = hash.update(source).digest("hex").slice(0, 16);
      this.emitFile({ type: "asset", fileName: "sw.js", source: source
        .replace("__SHELL__", JSON.stringify(paths)).replace("__VERSION__", JSON.stringify(version)) });
    },
  }],
  build: { target: "es2021", outDir: "../dist/mobile", emptyOutDir: true, sourcemap: false },
});
