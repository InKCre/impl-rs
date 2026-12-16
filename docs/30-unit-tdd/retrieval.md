# Rust Peer 检索

Rust Peer 实现共享的 [检索体系](../_shared/20-product-tdd/retrieval-architecture.md)和 [检索程序合同](../_shared/contracts/retrieval-program.md)。

| 用途 | 接口 | 执行方式 |
| --- | --- | --- |
| 特征比对 | HTTP `/retrieval/lexical`、`/retrieval/semantic`，MCP `query`，Agent `retrieve` | 查询已经持久化的文字投影或语义向量 |
| 结构查找 | 图 HTTP 接口、MCP `expand_entities` 和 `find_path` | 沿指定方向查找近邻或路径 |
| 组合与传导 | HTTP `POST /retrieval/programs`，MCP / Agent `run_retrieval_program` | 执行 v1 步骤并返回各步状态、分数和理由 |

检索程序在读取前校验整段程序。特征步骤合并各自的排名并保留命中依据。传导按层处理，各层按 Block ID、Relation ID 升序累加。扩展预算用尽时，返回已累计的条目及 `limit_reached`。所有传导得分和路径都随本次调用结束，执行过程只读。

相似度读取同一 profile 的 Relation 向量，按 profile、Relation 及端点版本检查投影。缺失或过期时用规则因子并累计 `similarity_missing`。决策模型只接收当前节点和前 16 条候选，以具名函数调用返回判断。模型权重只能减弱传导。一个步骤如有节点退回规则，记录为 `rules_fallback`，只要有一个有效模型判断便标记为非确定性。

HTTP 和两个工具共用 `{program}` 入参。HTTP 参数错误返回 422 和 `invalid_arguments`。本地验收通过 HTTP 建立语料拓扑、运行全部程序、检查 MCP 工具入口，结束后按本次 ID 删除资料。用独占本机开发库运行 `python3 scripts/accept_retrieval_program.py --config-json <私密配置>`。

设置了 `http_public_base_url` 的 Peer 在能力快照中公告 `core.retrieval_program.v1`，指向 `POST /retrieval/programs`。客户端通过现有 Peer 发现选择执行者。若对端未公告能力或返回 404、405、501，客户端可退回旧检索。
