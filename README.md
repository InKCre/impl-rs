# ![InKCre Rust](.github/banner.svg)

**English** · [简体中文](README.zh-CN.md)　 [![GitHub Actions](https://github.com/InKCre/impl-rs/actions/workflows/checks.yml/badge.svg)](https://github.com/InKCre/impl-rs/actions/workflows/checks.yml)

**Use [InKCre](https://github.com/InKCre) from Rust.** Build an app that reads an existing knowledge base or run a standalone HTTP server to collect RSS feeds and GitHub stars.

[Core SDK](crates/core) · [Server](crates/app) · [Command-line client](crates/cli) · [Contribute](CONTRIBUTING.md)

## Choose how to connect

**Writing an app?** Start with the [Core SDK](crates/core) and a PostgreSQL deployment you have permission to use. The [note extension](examples/note-extension) shows how to add a feature.

**Running a service?** The [HTTP server](crates/app) runs as a single binary. Explore the [RSS](extensions/rss) and [GitHub](extensions/github) extensions. Other apps on the same deployment can use what they collect.

Before connecting, [check compatibility and task ownership](docs/40-deployment/runtime.md#接入共享信息库). The [Python implementation](https://github.com/InKCre/impl-py) owns database migrations.

## Contribute

In a Git checkout, run `bash scripts/prepare.sh` to fetch the pinned SDK. Follow the [toolchain guide](CONTRIBUTING.md) and run `bash scripts/check.sh`. Acceptance against a real database is a separate step.

[Operations and recovery](docs/40-deployment/runtime.md) · [Documentation index](docs/index.md)
