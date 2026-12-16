# MCP Sink 检索

- `query` 的文字查询要求显式提供 `features`，支持 `lexical` 和 `semantic`，结果上限 50。两路命中按 RRF 合并，返回 `entity`、`label`、`score` 和 `reasons`，分支错误列在 `errors`。没有实际 Block 过滤条件时，词法先将命中归并到读取目标，并在理由中保留命中的表示件。
- 条件查询用 `resolver.eq` 或 `storage.eq` 分页读取 Block。文字查询可带相同过滤条件。有实际过滤条件时只返回 Block。
- 空词法结果附带同一过滤范围的 `lexical_index_coverage`，其中 `missing` 和 `stale` 分别标识缺失和过期投影。
- 词法查询可指定最多四个 `source_scopes`。每个 scope 用锚点 Block ID 和可选的 `options` 指定实时搜索范围。`include_info_base: false` 时仅搜索 Source。结果按请求顺序列在 `source_results`，命中用 `locator` 标识源内位置。已启用的 Mail 扩展支持实时文字搜索，每个 scope 最多 20 条。
- `expand_entities` 与 `find_path` 提供结构查找。传导和多步组合由只读工具 `run_retrieval_program` 执行。
- `use-inkcre` Skill 说明组合步骤和保留证据所需的记录。
