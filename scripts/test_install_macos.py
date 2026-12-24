"""Smoke test the signed release bundle after following README's build steps."""
import hashlib
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


installer = runpy.run_path(str(Path(__file__).with_name("install-macos.py")))


@unittest.skipUnless(sys.platform == "darwin", "requires a signed macOS bundle")
class LocalUpgrade(unittest.TestCase):
    def test_handoff(self):
        scratch = installer["ROOT"] / ".tmp"
        scratch.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=scratch) as tmp:
            base = Path(tmp).resolve()
            home = base / "work space"
            app = base / "Applications" / "NoEnding.app"
            main = app / "Contents/MacOS/noending"

            def upgrade():
                installer["install"](installer["BUILT"], app, base / "backups")

            codex = base / ".codex"
            env = dict(HOME=str(base), NOENDING_HOME=str(home), CODEX_HOME=str(codex),
                       PATH="/usr/bin:/bin:/usr/sbin:/sbin", TMPDIR=str(base))
            with patch.dict(os.environ, env, clear=True):
                upgrade()
                self.assertFalse(home.exists())
                (home / ".access").mkdir(parents=True)
                data = home / "vault/data"
                directory = data / "desktop-connector"
                directory.mkdir(mode=0o700, parents=True)
                before = main.stat().st_ino
                database = data / "noending.db"
                database.write_bytes(b"incompatible")
                with self.assertRaisesRegex(RuntimeError, "受保护"):
                    upgrade()
                self.assertEqual(before, main.stat().st_ino)
                self.assertEqual(database.read_bytes(), b"incompatible")
                database.unlink()
                (home / "data").symlink_to("vault/data")
                registration = directory / "service-desktop.json"
                previous = main.stat()
                record = dict(connector_dir=str(directory), executable=str(main),
                              hash=[0] * 20, debug=False, device=previous.st_dev,
                              inode=previous.st_ino, owner=os.getuid())
                registration.write_text(json.dumps(record))
                registration.chmod(0o600)
                # A host may reload before the GUI reopens. Preserve its
                # disabled state and custom settings across the path update.
                codex.mkdir()
                config = codex / "config.toml"
                old = home / "data/desktop-connector/api-v1/ne"
                config.write_text(
                    f'[mcp_servers.noending]\ncommand = "{old}"\nenabled = false\n'
                    f'args = ["mcp", "serve", "--home", "{home}"]\n'
                    '[mcp_servers.noending.env]\nNOENDING_EXTERNAL_HOST = "codex"\n'
                )
                upgrade()
                source = main.with_name("ne").read_bytes()
                stamp = hashlib.sha256(source).hexdigest()
                connector = directory / f"api-v2-{stamp}" / "ne"
                self.assertEqual(connector.read_bytes(), source)
                self.assertIn(str(connector), config.read_text())
                self.assertIn("enabled = false", config.read_text())
                installed = connector.stat().st_ino
                updated = json.loads(registration.read_text())
                self.assertNotEqual(updated["inode"], previous.st_ino)
                self.assertEqual(updated["inode"], main.stat().st_ino)
                self.assertEqual(updated["executable"], str(main))
                self.assertNotEqual(updated["hash"], record["hash"])
                self.assertEqual(registration.stat().st_mode & 0o077, 0)

                original = subprocess.check_output
                losses = 0

                def lost_reply(cmd, **kwargs):
                    nonlocal losses
                    output = original(cmd, **kwargs)
                    if "--refresh-installed-desktop" in cmd and losses:
                        losses -= 1
                        return ""
                    return output

                with patch.object(subprocess, "check_output", lost_reply):
                    losses = 1
                    upgrade()
                    self.assertEqual(losses, 0)
                    self.assertEqual(json.loads(registration.read_text())["inode"],
                                     main.stat().st_ino)
                    losses = 2
                    with self.assertRaisesRegex(RuntimeError, "已保留新安装"):
                        upgrade()
                    self.assertEqual(losses, 0)

                updated = json.loads(registration.read_text())
                self.assertEqual(updated["inode"], main.stat().st_ino)

                import fcntl
                fd = os.open(app.parent, os.O_RDONLY | os.O_DIRECTORY)
                try:
                    fcntl.flock(fd, fcntl.LOCK_EX)
                    with self.assertRaisesRegex(RuntimeError, "另一项安装"):
                        upgrade()
                finally:
                    os.close(fd)
                self.assertEqual(main.stat().st_ino, updated["inode"])

                with patch.dict(installer["install"].__globals__,
                                {"refresh": unittest.mock.Mock(side_effect=KeyboardInterrupt)}):
                    with self.assertRaisesRegex(SystemExit, "安装已中断"):
                        upgrade()
                # Running the signed desktop again reconciles an interrupted swap.
                self.assertTrue(installer["refresh"](app, home))
                updated = json.loads(registration.read_text())
                self.assertEqual(updated["inode"], main.stat().st_ino)

                self.assertEqual(connector.stat().st_ino, installed)
                registration.write_text("{}")
                with self.assertRaises(subprocess.CalledProcessError):
                    upgrade()
                self.assertEqual(main.stat().st_ino, updated["inode"])
                self.assertEqual(registration.read_text(), "{}")


if __name__ == "__main__":
    unittest.main()
