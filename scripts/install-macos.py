"""Install a locally built and signed bundle without starting the desktop."""
import ctypes
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]
BUNDLE = "NoEnding.app"
BIN = Path("Contents/MacOS")
BUILT = ROOT / "src-tauri/target/release/bundle/macos" / BUNDLE


def verify(app):
    if app.is_symlink() or not app.is_dir():
        raise RuntimeError(f"需要普通应用目录 {app}")
    subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "--deep",
                    "-R", '=identifier "app.noending.desktop"', app], check=True)
    for target in (app, app / BIN / "ne"):
        info = subprocess.check_output(
            ["/usr/bin/codesign", "-dv", "--verbose=3", target],
            stderr=subprocess.STDOUT, text=True)
        if not any("flags=" in line and "runtime" in line for line in info.splitlines()):
            raise RuntimeError(f"签名缺少 Hardened Runtime {target}")


def exchange(a, b):
    # RENAME_SWAP keeps the previous bundle available for a rollback.
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.renamex_np(os.fsencode(a), os.fsencode(b), 2):
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code))


def install(candidate, destination, backups):
    verify(candidate)
    destination.parent.mkdir(parents=True, exist_ok=True)
    import fcntl

    # A directory lock survives exchanging the two bundles. Serialize updates
    # even if two invocations selected different NoEnding Homes.
    fd = os.open(destination.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as exc:
            raise RuntimeError("另一项安装正在进行，原安装保持不变") from exc
        try:
            install_locked(candidate, destination, backups)
        except KeyboardInterrupt as exc:
            raise SystemExit(
                f"安装已中断。若应用已替换，请手动打开 {destination} 以刷新后台登记。"
                f"可在 {backups} 查看此次安装的备份。"
            ) from exc
    finally:
        os.close(fd)


def identity(path):
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    return info.st_dev, info.st_ino, info.st_ctime_ns


def refresh(destination, home):
    response = subprocess.check_output(
        [destination / BIN / "noending", "--refresh-installed-desktop"],
        env=dict(os.environ, NOENDING_HOME=str(home)), text=True)
    updated = json.loads(response)["updated"]
    if not isinstance(updated, bool):
        raise ValueError("无效的安装回执")
    return updated


def install_locked(candidate, destination, backups):
    if destination.is_symlink():
        raise RuntimeError("安装目标不能是符号链接")
    replacing = destination.exists()
    if replacing:
        verify(destination)
    backups.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix="mac-update-", dir=backups))
    if staging.stat().st_dev != destination.parent.stat().st_dev:
        raise RuntimeError("安装暂存目录和应用必须在同一卷上")
    staged = staging / BUNDLE
    subprocess.run(["/usr/bin/ditto", candidate, staged], check=True)
    verify(staged)
    status = json.loads(subprocess.check_output([staged / BIN / "ne", "service", "status"]))
    if status["data"]["state"] != "stopped":
        raise RuntimeError("请先完全退出 NoEnding 后台，原安装保持不变")
    home = Path(status["data"]["home"])
    database = home / "vault/data/noending.db"
    if identity(database) is not None or identity(home / "data/noending.db") is not None:
        check = subprocess.run([staged / BIN / "noending", "--check-installed-database"],
                               env=dict(os.environ, NOENDING_HOME=str(home)))
        if check.returncode:
            raise RuntimeError("数据库无法由候选版本直接打开，请通过本机已核验会话发起受保护升级。未替换程序。")
    registration = home / "vault/data/desktop-connector/service-desktop.json"
    before = identity(registration)
    if replacing:
        exchange(staged, destination)
    else:
        staged.rename(destination)
    try:
        verify(destination)
        updated = refresh(destination, home)
    except Exception:
        # The desktop publishes by atomic rename. A lost stdout response can
        # follow a successful commit. Only revert an unchanged registration.
        try:
            unchanged = identity(registration) == before
        except OSError:
            unchanged = False
        if unchanged:
            if replacing:
                exchange(staged, destination)
            else:
                destination.rename(staged)
            raise
        try:
            verify(destination)
            if not refresh(destination, home):
                raise RuntimeError("无法确认当前版本的登记")
            updated = True
        except Exception as exc:
            backup = f"。旧版保存在 {staged}" if replacing else ""
            raise RuntimeError(
                f"无法确认登记状态，已保留新安装。请手动打开 {destination}{backup}"
            ) from exc
    if replacing:
        print("旧版保存在", staged)
    print("安装完成", destination)
    print("已刷新后台启动登记" if updated
          else "当前工作区未登记此安装，保持原设置")


if __name__ == "__main__":
    if sys.platform != "darwin" or len(sys.argv) != 1:
        sys.exit("请在 macOS 上运行 python3 scripts/install-macos.py")
    install(BUILT, Path.home() / "Applications" / BUNDLE, ROOT / ".tmp")
