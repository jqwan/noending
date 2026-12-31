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


def prepare(previous, candidate, alter, verify=False, add_table=None, merge_dispatch=False,
            drop_dispatch_unmanaged=False):
    if drop_dispatch_unmanaged and (alter or add_table is not None or merge_dispatch):
        raise ValueError("移除 dispatch_unmanaged 需要独立演练")
    if merge_dispatch and (alter or add_table is not None):
        raise ValueError("合并派工需要独立演练")
    if add_table is not None and (alter or not add_table):
        raise ValueError("新增表需要独立指定一个表名，不能与 ALTER TABLE 混用")
    old = preview(previous, alter)
    changes = [f"add-table:{add_table}"] if add_table else []
    if merge_dispatch:
        changes = ["merge-dispatch"]
    if drop_dispatch_unmanaged:
        changes = ["drop-dispatch-unmanaged"]
    new = preview(candidate, changes)
    if any(old[key] != new[key] for key in ("application_id", "format", "baseline")):
        raise ValueError("开发转换要求应用、基线和格式号一致")
    if drop_dispatch_unmanaged:
        if (old["catalog"] != new.get("with_dispatch_unmanaged")
                or old["result"] != old["catalog"] or new["result"] != new["catalog"]):
            raise ValueError("源构建与目标构建的差异不止移除 dispatch_unmanaged")
    elif merge_dispatch:
        if old["catalog"] != new.get("before_merge") or new["result"] != new["catalog"]:
            raise ValueError("源结构与派工合并方案不符")
    elif add_table:
        if old["catalog"] != new.get("without_table") or new["result"] != new["catalog"]:
            raise ValueError("源构建与目标构建的差异不止指定的新增表")
    elif old["result"] != new["catalog"]:
        raise ValueError("演练结果与目标构建不一致")
    if old["definition"] == new["definition"]:
        if not verify or alter or changes or old["catalog"] != new["catalog"]:
            raise ValueError("结构未改变，无需生成开发转换方案")
        plan = None
    else:
        if not (alter or changes) or old["catalog"] == new["catalog"]:
            raise ValueError("无法用原位表变更覆盖此次定义变化")
        plan = dict(source=old["definition"], target=new["definition"],
                    catalog=old["catalog"], alter=alter)
        if add_table:
            plan["add_table"] = add_table
        if merge_dispatch:
            plan["merge_dispatch"] = True
        if drop_dispatch_unmanaged:
            plan["drop_dispatch_unmanaged"] = True
    if verify:
        if new["embedded"] != plan:
            raise ValueError("候选构建内嵌方案与演练结果不符")
        return dict(verified=True, definition=new["definition"], conversion=plan is not None)
    return plan


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verify", action="store_true", help="比对最终候选构建内嵌方案")
    parser.add_argument("--drop-dispatch-unmanaged", action="store_true", help="仅移除旧的 dispatch_unmanaged 表及其记录")
    parser.add_argument("--merge-dispatch", action="store_true", help="合并派工存储")
    parser.add_argument("--add-table", metavar="NAME", help="独立新增目标构建中定义的普通表，只传表名")
    parser.add_argument("previous", type=Path, help="原版本 ne 可执行文件")
    parser.add_argument("candidate", type=Path, help="目标版本 ne 可执行文件")
    parser.add_argument("alter", nargs="*", help="经审查的 ALTER TABLE 子句，省略 ALTER TABLE 前缀")
    try:
        print(json.dumps(prepare(**vars(parser.parse_args())), separators=(",", ":")))
    except (OSError, KeyError, ValueError) as error:
        parser.error(str(error))
