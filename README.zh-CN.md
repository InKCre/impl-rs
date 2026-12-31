# InKCre 的 Rust 实现

[English](README.md) · **简体中文**

**InKCre 的 Rust 服务端、开发库和命令行工具。**

[InKCre](https://github.com/InKCre) 是一个自己部署的资料库，你和 AI 助手可以在里面一起搜索存过的文章、邮件、书签和笔记。如果你想用 Rust 读写这个资料库，就从这里开始。它和 Python 服务端使用同一个 PostgreSQL 数据库。

**只是想用 InKCre？** 请选择 [Python 服务端](https://github.com/InKCre/impl-py/blob/main/README.zh-CN.md)，它更容易安装，支持的来源也更多。这个仓库没有现成的安装包。

| 目录 | 内容 |
| --- | --- |
| [`crates/core`](crates/core) | 可以嵌入自己 Rust 程序的库 |
| [`crates/app`](crates/app) | HTTP 和 MCP 服务端 |
| [`crates/cli`](crates/cli) | 命令行客户端 |
| [`extensions`](extensions) | 用 Rust 编写的扩展 |

[运行说明](docs/40-deployment/runtime.md) · [文档](docs/index.md) · [参与贡献](CONTRIBUTING.md)
