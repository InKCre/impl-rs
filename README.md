# InKCre Rust

Embed the [Rust Core SDK](crates/core) in your app or run the [HTTP server](crates/app) as a single binary against an existing PostgreSQL knowledge base. The Rust implementation also includes a [command-line client](crates/cli).
The server can collect RSS feeds and GitHub stars for other [InKCre apps and AI agents](https://github.com/InKCre) to use.

## 选择接入方式

- **在自己的程序里使用已有资料。** 嵌入 [Rust Core SDK](crates/core)，连接已获准使用的共享信息库。扩展示例见 [note-extension](examples/note-extension)。
- **独立运行采集服务。** 用 [HTTP 服务](crates/app)运行 [RSS](extensions/rss)、[GitHub](extensions/github) 等扩展。其他应用连接同一个信息库，就能利用已收入的资料。命令行客户端见 [HTTP CLI](crates/cli)。

数据库迁移由 [Python 实现](https://github.com/InKCre/impl-py)维护。接入已有部署前，先[核对兼容版本和任务接管范围](docs/40-deployment/runtime.md#接入共享信息库)。

[开发与贡献](CONTRIBUTING.md) · [运行与恢复](docs/40-deployment/runtime.md) · [文档索引](docs/index.md)
