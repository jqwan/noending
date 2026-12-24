"""Rehearse an in-place development delta using two disposable, empty Homes."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
from contextlib import closing

ROOT = Path(__file__).resolve().parents[1]


def fresh(binary, home):
    response = subprocess.check_output(
        [binary.resolve(strict=True), "status", "--home", home],
        env=dict(os.environ, NOENDING_HOME=str(home)), text=True)
    if Path(json.loads(response)["data"]["home"]).resolve() != home.resolve():
        raise RuntimeError("构建未使用指定的隔离工作区")
    for relative in ("vault/data/noending.db", "data/noending.db"):
        path = home / relative
        if path.is_file() and home.resolve() in path.resolve().parents:
            return closing(sqlite3.connect(path.resolve().as_uri() + "?mode=rw", uri=True))
    raise RuntimeError("未找到隔离工作区的数据库")


def catalog(conn):
    digest = hashlib.sha256()
    for row in conn.execute("""SELECT type,name,tbl_name,sql FROM sqlite_schema
                               WHERE name NOT GLOB 'sqlite_*' ORDER BY name,type"""):
        for value in row:
            digest.update(value.replace("\r\n", "\n").encode() + b"\0")
    return digest.hexdigest()


def identity(conn):
    return conn.execute("""SELECT application_id,user_version,
        (SELECT value FROM settings WHERE key='database.baseline'),
        (SELECT value FROM settings WHERE key='database.definition')
        FROM pragma_application_id,pragma_user_version""").fetchone()


def prepare(previous, candidate, alter):
    scratch = ROOT / ".tmp"
    scratch.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=scratch) as directory:
        root = Path(directory)
        with fresh(previous, root / "old") as old, fresh(candidate, root / "new") as new:
            src, dst = identity(old), identity(new)
            if src[:3] != dst[:3] or not all(src) or not dst[3] or src[3] == dst[3]:
                raise ValueError("需要同一基线、同一格式号下的两个不同开发结构")
            before = catalog(old)
            old.execute("PRAGMA foreign_keys=ON")
            old.execute("BEGIN IMMEDIATE")
            for clause in alter:
                if ";" in clause:
                    raise ValueError("每个参数只能包含一个 ALTER TABLE 子句")
                old.execute("ALTER TABLE " + clause)
            if catalog(old) != catalog(new) or before == catalog(new):
                raise ValueError("转换结果与目标构建不一致或没有实际结构变化")
            if old.execute("PRAGMA foreign_key_check").fetchone() or old.execute(
                    "PRAGMA integrity_check").fetchone() != ("ok",):
                raise ValueError("开发转换完整性检查失败")
            return dict(source=src[3], target=dst[3], catalog=before, alter=alter)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("previous", type=Path, help="原版本 ne 可执行文件")
    parser.add_argument("candidate", type=Path, help="目标版本 ne 可执行文件")
    parser.add_argument("alter", nargs="+", help="经审查的 ALTER TABLE 子句，省略 ALTER TABLE 前缀")
    print(json.dumps(prepare(**vars(parser.parse_args())), separators=(",", ":")))
