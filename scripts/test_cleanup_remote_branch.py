import importlib.util
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).resolve().with_name("cleanup-remote-branch.py")


class CleanupTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.repo = Path(temp.name) / "work"
        self.repo.mkdir()
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        self.env.update(GIT_ALLOW_PROTOCOL="file", GIT_CONFIG_GLOBAL=os.devnull,
                        GIT_CONFIG_NOSYSTEM="1", PYTHONUTF8="1")
        self.git("init", "-q", "--bare", "-b", "main", "../origin.git")
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.invalid")
        self.git("remote", "add", "origin", "../origin.git")
        self.git("commit", "-qm", "base", "--allow-empty")
        self.base = self.git("rev-parse", "HEAD")
        self.git("push", "-q", "origin", "main", "HEAD:refs/heads/ci/test", "HEAD:refs/heads/keep")
        self.git("commit", "-qm", "next", "--allow-empty")
        self.tip = self.git("rev-parse", "HEAD")

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.repo, env=self.env,
                                       stderr=subprocess.PIPE, encoding="utf-8").strip()

    def cleanup(self, branch, pushed, *options, error=None):
        result = subprocess.run([sys.executable, "-B", SCRIPT, branch, pushed, *options],
                                cwd=self.repo, env=self.env, capture_output=True, encoding="utf-8")
        if error:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
        else:
            self.assertEqual(result.returncode, 0, result.stderr)

    def branches(self):
        return self.git("ls-remote", "--heads", "origin")

    def test_preview_then_delete_only_the_merged_branch_once(self):
        self.git("push", "-q", "origin", "main")
        before = self.branches()
        self.cleanup("ci/test", self.base)
        self.assertEqual(self.branches(), before)
        for _ in range(2):
            self.cleanup("ci/test", self.base, "--delete")
            self.assertEqual(self.branches(), f"{self.base}\trefs/heads/keep\n{self.tip}\trefs/heads/main")

    def test_checks_original_push_and_remote_main_not_local_main(self):
        self.git("push", "-q", "origin", "HEAD:refs/heads/ci/test")
        before = self.branches()
        self.cleanup("main", self.base, "--delete", error="临时分支名")
        self.cleanup("ci/test", "HEAD", "--delete", error="完整提交号")
        self.cleanup("ci/test", self.base, "--delete", error="分支已变化")
        self.cleanup("ci/test", self.tip, "--delete", error="已进入远端 main")
        self.assertEqual(self.branches(), before)

    def test_refuses_other_default_branch_or_multiple_push_destinations(self):
        before = self.branches()
        self.git("--git-dir=../origin.git", "symbolic-ref", "HEAD", "refs/heads/ci/test")
        self.cleanup("ci/test", self.base, "--delete", error="默认分支")
        self.git("--git-dir=../origin.git", "symbolic-ref", "HEAD", "refs/heads/main")
        self.git("remote", "set-url", "--add", "--push", "origin", "../origin.git")
        self.git("remote", "set-url", "--add", "--push", "origin", "../other.git")
        self.cleanup("ci/test", self.base, "--delete", error="读写地址")
        self.assertEqual(self.branches(), before)

    def test_branch_advanced_between_check_and_push_is_preserved(self):
        self.git("push", "-q", "origin", "main")
        spec = importlib.util.spec_from_file_location("cleanup", SCRIPT)
        script = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(script)

        def race(*args):
            if args[0] == "push":
                self.git("push", "-q", "origin", "HEAD:refs/heads/ci/test")
            return self.git(*args)

        with patch.object(script, "git", race), self.assertRaises(subprocess.CalledProcessError):
            script.cleanup("ci/test", self.base, delete=True)
        self.assertIn(f"{self.tip}\trefs/heads/ci/test", self.branches())


if __name__ == "__main__":
    unittest.main()
