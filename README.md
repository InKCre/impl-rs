# InKCre in Rust

**English** · [简体中文](README.zh-CN.md)

**A Rust server, library and command line for InKCre.**

[InKCre](https://github.com/InKCre) is a self-hosted library that lets you and your AI assistants search saved articles, email, bookmarks and notes together. This repository is for people who want to work with that library from Rust. It uses the same PostgreSQL database as the Python server.

**Just want to use InKCre?** Start with the [Python server](https://github.com/InKCre/impl-py). It is easier to install and supports more sources. This repository has no ready-made downloads.

| Folder | What it contains |
| --- | --- |
| [`crates/core`](crates/core) | A library to embed in your own Rust program |
| [`crates/app`](crates/app) | The HTTP and MCP server |
| [`crates/cli`](crates/cli) | The command line client |
| [`extensions`](extensions) | Extensions written in Rust |

[Running it](docs/40-deployment/runtime.md) · [Documentation](docs/index.md) · [Contributing](CONTRIBUTING.md)
