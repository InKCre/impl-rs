# 参与 Rust 维护

## 准备与静态检查

在 Git 检出的仓库根目录运行 `bash scripts/prepare.sh`。它按 Git 索引中的固定引用检出缺失的 `vendor/ext-reg` SDK，保留已有工作树和改动，遇到版本不符或本地改动时给出处理办法。更新 SDK 引用时只选外部所有者长期提供的可取得提交，并同步锁文件。共享说明由其[权威仓库](docs/_shared/00-meta/submodule-operations.md)维护。

安装 Python 3.11 或更新版本及 [rust-toolchain.toml](rust-toolchain.toml) 指定的 Rust 工具链后，运行 `bash scripts/check.sh`。SDK 引用和工作树状态通过只读校验后，入口检查主 workspace 和独立 SDK 的依赖边界、格式、锁定依赖下的编译、Clippy 和 Rustdoc。

## 运行验收

当前阶段以编译、静态检查和显式端到端验收交付，暂不扩展自动化测试规模。静态检查完成后，按变更范围显式运行 `python3 scripts/acceptance.py`（HTTP 服务与可选示例扩展）、`python3 scripts/accept_lexical.py`（词法维护）或 `python3 scripts/accept_runtime.py`（RSS 扩展运行链路）。用 `--help` 查看所需二进制和私密配置参数。交付候选包可在 GitHub Actions 手动运行 `impl-rs checks` 检查 Linux 打包。真实消费者、第三方与独占开发库的选择见[运行与恢复](docs/40-deployment/runtime.md#开发与验收)。

[组织治理](https://github.com/InKCre/.github/blob/main/GOVERNANCE.md) · [验证政策](https://github.com/InKCre/.github/blob/main/TESTING.md)
