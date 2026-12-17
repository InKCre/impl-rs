#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

case "${*}" in
    ""|--check) ;;
    *) printf '用法：bash scripts/prepare.sh [--check]\n' >&2; exit 2 ;;
esac

sdk=vendor/ext-reg
entry=$(git ls-files --stage -- "$sdk")
read -r mode expected stage _ <<< "$entry"
if [[ "$mode" != 160000 || "$stage" != 0 ]]; then
    printf 'Git 索引没有 %s 的固定引用。请在 Rust 仓库检出中解决索引冲突或恢复 gitlink。\n' "$sdk" >&2
    exit 1
fi

fail() {
    printf '%s（固定引用 %s）\n%s\n' "$sdk" "$expected" "$1" >&2
    exit 1
}

if [[ -L "$sdk" || ( -e "$sdk" && ! -d "$sdk" ) ]]; then
    fail '已有文件或符号链接。请先移出该路径，再运行 bash scripts/prepare.sh。'
fi

if [[ ! -e "$sdk/.git" ]]; then
    if [[ -d "$sdk" ]]; then
        contents=$(ls -Ab "$sdk") || fail '无法读取 SDK 目录，请检查权限。'
        if [[ -n "$contents" ]]; then
            fail '目录已有文件。请保留并移出这些文件，再运行 bash scripts/prepare.sh。'
        fi
    fi
    if [[ "${1:-}" == --check ]]; then
        fail 'SDK 尚未检出。请运行 bash scripts/prepare.sh。'
    fi
    git submodule update --init --checkout -- "$sdk" ||
        fail 'SDK 检出失败。请核对上面的 Git 错误，再运行 bash scripts/prepare.sh。'
fi

actual=$(git -C "$sdk" rev-parse --verify HEAD) ||
    fail '无法读取 SDK 提交。请检查并保留现有目录，再重新准备。'
changes=$(git --no-optional-locks -C "$sdk" status --porcelain=v1 --untracked-files=all --ignore-submodules=none) ||
    fail '无法读取 SDK 工作树状态。请检查上面的 Git 错误。'
if [[ -n "$changes" ]]; then
    printf '当前 SDK 提交 %s，本地状态：\n%s\n' "$actual" "$changes" >&2
    fail '请先保存 SDK 改动，再运行 bash scripts/prepare.sh --check。'
fi
if [[ "$actual" != "$expected" ]]; then
    fail "当前 SDK 提交为 ${actual}。请保留该提交后执行 git submodule update --init --checkout -- ${sdk}。"
fi
if [[ ! -f "$sdk/runtimes/core-rs/Cargo.toml" || ! -f "$sdk/runtimes/core-rs/Cargo.lock" ]]; then
    fail 'Rust SDK 文件不完整。请核对 SDK 工作树是否检出了 runtimes/core-rs。'
fi

printf 'Rust SDK 已就绪：%s @ %s\n' "$sdk" "$expected"
