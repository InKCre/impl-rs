#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

bash scripts/prepare.sh --check

python3 - <<'PYEND'
import tomllib
from pathlib import Path

for lock in ("Cargo.lock", "vendor/ext-reg/runtimes/core-rs/Cargo.lock"):
    for package in tomllib.loads(Path(lock).read_text())["package"]:
        if package["name"] == "inkcre-core":
            direct = {dep.split()[0] for dep in package["dependencies"]}
            if host := direct & {"axum", "clap", "dotenvy", "inkcre-app"}:
                raise SystemExit(f"Core depends on host libraries: {sorted(host)}")
        if package["name"].lower() == "litellm":
            raise SystemExit(f"{lock} includes prohibited dependency {package['name']}")
PYEND

cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked

sdk_manifest=vendor/ext-reg/runtimes/core-rs/Cargo.toml
cargo fmt --manifest-path "$sdk_manifest" -- --check
cargo clippy --manifest-path "$sdk_manifest" --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --manifest-path "$sdk_manifest" --no-deps --locked

printf '\n静态检查通过。运行验收请按变更范围选择 CONTRIBUTING.md 中的入口。\n'
