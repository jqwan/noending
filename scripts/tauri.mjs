// Leave all explicit CLI options, help, packaging and other targets to Tauri.
if (process.argv.length === 3 && process.argv[2] === "dev") {
  const { dev } = await import("./desktop-dev.mjs");
  await dev();
} else {
  await import("@tauri-apps/cli/tauri.js");
}
