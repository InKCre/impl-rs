# ![InKCre Rust](.github/banner.svg)

[English](README.md) · **简体中文**　 [![GitHub Actions](https://github.com/InKCre/impl-rs/actions/workflows/checks.yml/badge.svg)](https://github.com/InKCre/impl-rs/actions/workflows/checks.yml)

**用 Rust 访问 [InKCre](https://github.com/InKCre) 个人知识库。** 可以把 Core SDK 嵌入已有应用，也可以独立运行一个 HTTP 服务，采集 RSS 订阅和 GitHub 收藏。

[Core SDK](crates/core) · [HTTP 服务](crates/app) · [命令行客户端](crates/cli) · [参与开发](CONTRIBUTING.md)

## 选择接入方式

- **在自己的程序里使用已有资料。** 嵌入 [Rust Core SDK](crates/core)，连接已获准使用的共享信息库。扩展示例见 [note-extension](examples/note-extension)。
- **独立运行采集服务。** 用 [HTTP 服务](crates/app)运行 [RSS](extensions/rss)、[GitHub](extensions/github) 等扩展。其他应用连接同一个信息库，就能利用已收入的资料。命令行客户端见 [HTTP CLI](crates/cli)。

数据库迁移由 [Python 实现](https://github.com/InKCre/impl-py)维护。接入已有部署前，先[核对兼容版本和任务接管范围](docs/40-deployment/runtime.md#接入共享信息库)。

## 参与开发

在 Git 工作树中运行 `bash scripts/prepare.sh` 取得指定的 SDK，按贡献指南安装工具链后运行 `bash scripts/check.sh`。接入真实数据库的验收需单独执行。

[开发与贡献](CONTRIBUTING.md) · [运行与恢复](docs/40-deployment/runtime.md) · [文档索引](docs/index.md)
