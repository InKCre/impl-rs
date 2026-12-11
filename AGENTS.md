# InKCre Rust

用英文思考。聊天、文档、PR 和 Issue 使用中文。按任务授权修改，保留其他人的改动。GitHub 操作遵循[组织治理](https://github.com/InKCre/.github/blob/main/GOVERNANCE.md)。

从[文档索引](docs/index.md)进入共享产品、内部架构和部署知识。按[贡献指南](CONTRIBUTING.md)准备环境和检查改动。共享文档按[公共维护规则](docs/_shared/00-meta/submodule-operations.md)。

- 非平凡软件任务从 `svc-workflow` 开始，按需使用 `svc-specs`、`svc-task-packet` 和 `svc-verification`。暂态计划和验收证据放在本机任务记录。
- Rust Peer 以部署准入的身份直连 PostgreSQL。数据库 schema 与迁移由 impl-py 维护。Rust 的开发和验收禁止用超级用户绕过权限或重置共享数据库。
- 将配置文件作为数据解析。连接串、口令、令牌及第三方业务内容不得出现在日志、公开错误和可共享任务证据中。
- 禁止安装、引入、调用或使用 LiteLLM。
- 本仓许可证由项目所有者决定。保留外部依赖与 SDK 的既有许可。

若存在 `AGENTS.local.md`，在本文件后读取。
