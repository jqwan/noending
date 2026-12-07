import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Serve only this independent subtree on the private remote origin.
export default defineConfig({
  root: "mobile",
  base: "/mobile/",
  plugins: [react()],
  build: { target: "es2021", outDir: "../dist/mobile", emptyOutDir: true, sourcemap: false },
});
