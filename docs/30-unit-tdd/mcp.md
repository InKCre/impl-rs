# MCP Sink 检索

- `query` 的文字查询要求显式提供 `features`，支持 `lexical` 和 `semantic`，上限 50。两路命中按 RRF 合并。每条结果含 `entity`、`score` 和 `reasons`，分支错误列在 `errors`。
- 条件查询用 `resolver.eq` 或 `storage.eq` 分页读取 Block。文字查询可带相同过滤条件。有实际过滤条件时只返回 Block。
- 空词法结果附带同一过滤范围的 `lexical_index_coverage`，其中 `missing` 和 `stale` 分别标识缺失和过期投影。显式 `source_scopes` 的结果单列于 `source_results`，由此 Peer 注册的 Source 处理器决定是否可执行文字查询。
- `expand_entities` 与 `find_path` 提供结构查找。传导和多步组合由只读工具 `run_retrieval_program` 执行。
- `use-inkcre` Skill 说明组合步骤和保留证据所需的记录。
