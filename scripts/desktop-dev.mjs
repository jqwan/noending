// Vite and the Rust watcher belong to the developer's shell. The desktop
// owns its own lifetime, including CLI restarts and version handoffs.
import { execFile, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { constants, createReadStream, watch } from "node:fs";
import { copyFile, mkdir, mkdtemp, rmdir, unlink } from "node:fs/promises";
import { basename, dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { promisify } from "node:util";

const cwd = resolve("src-tauri");
const run = promisify(execFile);

async function digest(file) {
  const hash = createHash("sha256");
  for await (const bytes of createReadStream(file)) hash.update(bytes);
  return hash.digest("hex");
}

async function build() {
  // Cargo reports the path even with a custom target directory or triple.
  const cargo = spawn("cargo", ["build", "--bin", "noending", "--message-format=json-render-diagnostics"], {
    cwd, stdio: ["ignore", "pipe", "inherit"], windowsHide: true,
  });
  let file;
  createInterface({ input: cargo.stdout }).on("line", line => {
    let artifact;
    try {
      artifact = JSON.parse(line);
    } catch {
      console.warn(line);
      return;
    }
    if (artifact.reason === "compiler-artifact" && artifact.target.name === "noending" && artifact.executable) {
      file = artifact.executable;
    }
  });
  const [code] = await once(cargo, "close");
  if (code !== 0 || !file) throw new Error("编译失败，修正并保存后重试。");
  return { file, id: await digest(file) };
}

async function status(file) {
  const { stdout } = await run(file, ["service", "status"], { cwd, windowsHide: true, timeout: 8000 });
  const { ok, data } = JSON.parse(stdout);
  if (!ok || !data?.state) throw new Error("未能核验后台状态。");
  return data;
}

// Keep the debug/noending suffix checked both by the running desktop and
// by previously installed macOS connectors, including after a handoff.
export function developmentImage(folder, file, platform = process.platform) {
  return join(platform === "darwin" ? join(folder, "debug") : folder, basename(file));
}

async function open({ file, id }) {
  // In particular, Windows cannot relink a running .exe. Keep its command
  // path intact for embedded tools and for restarts between compilations.
  const folder = await mkdtemp(join(dirname(file), "noending-dev-"));
  const image = developmentImage(folder, file);
  try {
    if (dirname(image) !== folder) await mkdir(dirname(image), { mode: 0o700 });
    await copyFile(file, image, constants.COPYFILE_FICLONE | constants.COPYFILE_EXCL);
    if (await digest(image) !== id) throw new Error("编译产物已变化，请重新保存。");
    const child = spawn(image, [], {
      cwd, detached: true, windowsHide: true, stdio: ["ignore", "ignore", "inherit"],
    });
    await once(child, "spawn");
    child.unref();
    return { image, child };
  } catch (error) {
    await discard(image);
    throw error;
  }
}

// Only remove a private copy created by this watcher after confirming its
// replacement on the same Home. A detached owner still needs its executable.
async function discard(image) {
  if (!image) return;
  try {
    const dir = dirname(image);
    await unlink(image).catch(error => { if (error.code !== "ENOENT") throw error; });
    await rmdir(dir);
    if (process.platform === "darwin" && basename(dir) === "debug") await rmdir(dirname(dir));
  } catch (error) {
    console.warn("[dev] 未清理旧开发副本", error.message);
  }
}

export function reloader(ops = { build, status, open, discard, delay }) {
  let active;
  let waiting;
  let running = false;
  let dirty = false;

  async function rebuild() {
    const candidate = await ops.build();
    while (!dirty) {
      const owner = await ops.status(candidate.file);
      // Saving source must not undo an explicit stop or a switch to another
      // desktop. A CLI restart does change PID but keeps the same build.
      if (active && (owner.state !== "running" || owner.build_id !== active.id || owner.home !== active.home)) {
        throw new Error("原开发版已关闭或切换。要重新打开，请重新运行 pnpm tauri dev。");
      }
      if (waiting && owner.instance_id !== waiting) throw new Error("等待期间后台已切换，已取消这次交接。");
      if (owner.state === "running" && owner.build_id === candidate.id) {
        if (active) return;
      } else if (owner.state === "running" && (owner.busy_reason || (owner.terminals && owner.busy_reason !== null))) {
        if (!waiting) console.warn("[dev] 新构建待生效，内嵌终端空闲后再切换。");
        waiting = owner.instance_id;
        await ops.delay(1500);
        continue;
      } else if (!["running", "stopped"].includes(owner.state)) {
        throw new Error("后台尚未就绪，请稍后重新保存。");
      }
      if (dirty) return;
      waiting = undefined;
      const launched = await ops.open(candidate);
      const deadline = Date.now() + 45_000;
      while (Date.now() < deadline) {
        await ops.delay(300);
        if (launched.child.exitCode || launched.child.signalCode) throw new Error("开发版启动失败，未确认交接。");
        const next = await ops.status(launched.image);
        if (next.state !== "running" || next.build_id !== candidate.id) continue;
        const owns = launched.child.pid === next.pid;
        // A same-build launcher exits only after the resident opened its UI.
        if (!owns && launched.child.exitCode !== 0) continue;
        if (active?.home === next.home) await ops.discard(active.image);
        if (!owns) await ops.discard(launched.image);
        active = { id: candidate.id, home: next.home, image: owns ? launched.image : undefined };
        console.log(`[dev] NoEnding 已就绪 · PID ${next.pid} · ${candidate.id.slice(0, 8)}`);
        return;
      }
      throw new Error("未确认新开发版就绪，请用 ne service status 核对。");
    }
  }

  return async function reload() {
    dirty = true;
    if (running) return;
    running = true;
    while (dirty) {
      dirty = false;
      try {
        await rebuild();
      } catch (error) {
        console.error("[dev]", error.message);
      }
    }
    running = false;
  };
}

export async function dev() {
  const { createServer } = await import("vite");
  const server = await createServer();
  await server.listen();
  server.printUrls();
  const reload = reloader();
  let timer;
  function changed() {
    clearTimeout(timer);
    timer = setTimeout(reload, 250);
  }
  for (const dir of ["src", "capabilities", "icons", "resources", "prompts", "skills"]) {
    watch(join(cwd, dir), { recursive: true }, changed);
  }
  watch(cwd, (_, name) => {
    if (name && /^(Cargo\.(toml|lock)|build\.rs|tauri(\.\w+)?\.conf\.json|windows-app-manifest\.xml)$/.test(name)) {
      changed();
    }
  });
  await reload();
}
