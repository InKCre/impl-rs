# Rust Peer 检索

Rust Peer 实现共享的 [检索体系](../_shared/20-product-tdd/retrieval-architecture.md)和 [检索程序合同](../_shared/contracts/retrieval-program.md)。

| 用途 | 接口 | 执行方式 |
| --- | --- | --- |
| 特征比对 | HTTP `/retrieval/lexical`、`/retrieval/semantic`，MCP `query`，Agent `retrieve` | 查询已经持久化的文字投影或语义向量 |
| 结构查找 | 图 HTTP 接口、MCP `expand_entities` 和 `find_path` | 沿指定方向查找近邻或路径 |
| 组合与传导 | HTTP `POST /retrieval/programs`，MCP / Agent `run_retrieval_program` | 执行 v1 步骤并返回各步状态、分数和理由 |

检索程序在读取前校验整段程序。特征步骤合并各自的排名并保留命中依据，每个条目最多八条理由。两种特征的投影缺表 (`42P01`) 或缺列 (`42703`) 返回 `unavailable`，权限不足等其他数据库故障返回 `failed`。无 Block 过滤时，词法先按公共原件关系及已注册 resolver 的 `lexical_parts` 归并，再为读取目标排序。Mail resolver 在启用时注册正文归并规则。当前 stdio resolver 能力协议只声明入边和出边的读取范围，第三方 stdio 扩展需要协议增加归并规则字段后才能声明自己的 `lexical_parts`。

传导按层处理，各层按 Block ID、Relation ID 升序累加。传导每批最多读取 32 个节点，一跳扩展一次读取种子的边。边预算限制返回应用的行数，数据库仍需筛选邻接候选。若下一节点的可用边会超出预算，在该节点前停止并返回已累计的条目及 `limit_reached`。相似度按批读取同一 profile 的 Relation 向量，按 profile、Relation 及端点版本检查投影。缺失或过期时用规则因子并累计 `similarity_missing`。

通过部署配置 `retrieval.decision_model` 设置模型 ID 字符串。决策模型只接收当前节点和前 16 条候选，以具名函数调用返回判断。模型权重只能减弱传导。候选准备失败时回退到规则，只有派发给模型适配器的调用计入预算。一个步骤如有节点退回规则，记录为 `rules_fallback`，只要有一个有效模型判断便标记为非确定性。检索对资料、关系和索引只读，可正常记录观测事件。

HTTP 和两个工具共用 `{program}` 入参。HTTP 参数错误返回 422 和 `invalid_arguments`。本地验收通过 HTTP 在同一拓扑运行语料和 MCP、Agent 入口，使用环回模型和 IMAP 夹具。先构建 `inkcre` 和 `inkcre-mail-extension`，再用独占本机开发库及非超级用户 `inkcre_core` 运行 `python3 scripts/accept_retrieval_program.py --config-json <私密配置>`。可用 `--binary`、`--mail-binary` 和 `--psql` 指定二进制路径。

MCP 工具内部失败沿用 `isError` 和 `structuredContent.error.code="failed"`。空白 resolver 谓词在 Rust 的三个入口均会被拒绝，SDK 的提前校验由 TS 仓库负责。

设置了 `http_public_base_url` 的 Peer 在能力快照中公告 `core.retrieval_program.v1`，指向 `POST /retrieval/programs`。客户端通过现有 Peer 发现选择执行者。若对端未公告能力或返回 404、405、501，客户端可退回旧检索。
