"""Prepare or verify a conversion from trusted ne builds, without opening a Home."""
import argparse
import json
from pathlib import Path
import subprocess


def preview(binary, clauses=()):
    result = subprocess.run([binary.resolve(strict=True), "dev-schema", *clauses],
                            capture_output=True, text=True, encoding="utf-8")
    if result.returncode:
        raise ValueError(f"{binary} 无法演练。请确认版本支持 dev-schema 并检查变更子句。"
                         f" {result.stdout.strip() or result.stderr.strip()}")
    return json.loads(result.stdout)["data"]


def prepare(previous, candidate, alter, verify=False):
    old = preview(previous, alter)
    new = preview(candidate)
    if any(old[key] != new[key] for key in ("application_id", "format", "baseline")):
        raise ValueError("开发转换要求应用、基线和格式号一致")
    if old["result"] != new["catalog"]:
        raise ValueError("演练结果与目标构建不一致")
    if old["definition"] == new["definition"]:
        if not verify or alter or old["catalog"] != new["catalog"]:
            raise ValueError("结构未改变，无需生成开发转换方案")
        plan = None
    else:
        if not alter or old["catalog"] == new["catalog"]:
            raise ValueError("无法用原位表变更覆盖此次定义变化")
        plan = dict(source=old["definition"], target=new["definition"],
                    catalog=old["catalog"], alter=alter)
    if verify:
        if new["embedded"] != plan:
            raise ValueError("候选构建内嵌方案与演练结果不符")
        return dict(verified=True, definition=new["definition"], conversion=plan is not None)
    return plan


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verify", action="store_true", help="比对最终候选构建内嵌方案")
    parser.add_argument("previous", type=Path, help="原版本 ne 可执行文件")
    parser.add_argument("candidate", type=Path, help="目标版本 ne 可执行文件")
    parser.add_argument("alter", nargs="*", help="经审查的 ALTER TABLE 子句，省略 ALTER TABLE 前缀")
    try:
        print(json.dumps(prepare(**vars(parser.parse_args())), separators=(",", ":")))
    except (OSError, KeyError, ValueError) as error:
        parser.error(str(error))
