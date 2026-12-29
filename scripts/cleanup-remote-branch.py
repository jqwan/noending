"""Check one delivery's temporary branch against origin/main, then optionally delete it."""
import argparse
import re
import subprocess
import sys


def git(*args):
    return subprocess.check_output(["git", *args], encoding="utf-8").rstrip("\r\n")


def remote_refs(*patterns):
    lines = git("ls-remote", "--symref", "origin", *patterns).splitlines()
    # A symbolic HEAD also has a second line containing its object ID.
    return {name: value for value, name in (line.split("\t") for line in lines)
            if name != "HEAD" or value.startswith("ref: ")}


def cleanup(branch, pushed, delete):
    ref = f"refs/heads/{branch}"
    git("check-ref-format", ref)
    if branch == "main" or not re.fullmatch(r"[0-9a-f]{40}", pushed):
        sys.exit("请指定临时分支名和本次推送时记录的完整提交号。")
    push_urls = git("remote", "get-url", "--push", "--all", "origin").splitlines()
    if push_urls != [git("remote", "get-url", "origin")]:
        sys.exit("origin 读写地址不唯一或不一致，保留分支。")

    main = "refs/heads/main"
    refs = remote_refs("HEAD", main, ref)
    if refs.get("HEAD") != f"ref: {main}" or main not in refs:
        sys.exit("无法确认远端默认分支是 main，保留分支。")
    if ref not in refs:
        print(f"远端已无 {branch}")
        return
    if refs[ref] != pushed:
        sys.exit("分支已变化，保留分支。")
    try:
        git("--no-replace-objects", "merge-base", "--is-ancestor", pushed, refs[main])
    except subprocess.CalledProcessError:
        sys.exit("无法确认本次提交已进入远端 main，保留分支。")
    if not delete:
        print(f"已合入 main，预览保留 origin/{branch} @ {pushed}")
        return

    # Compare against the original push even if a background fetch moved origin/<branch>.
    git("push", "--no-follow-tags", f"--force-with-lease={ref}:{pushed}", "origin", f":{ref}")
    if ref in remote_refs(ref):
        sys.exit("远端仍有同名分支，停止并核对。")
    print(f"已清理 origin/{branch} @ {pushed}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("branch")
    parser.add_argument("pushed", help="完整提交号，取自本次临时分支推送记录")
    parser.add_argument("--delete", action="store_true", help="获准后删除，默认只检查")
    args = parser.parse_args()
    try:
        cleanup(args.branch, args.pushed, args.delete)
    except subprocess.CalledProcessError:
        sys.exit("Git 操作失败，请核对远端状态。")
