---
name: use-inkcre
description: 当用户过去收集的信息能提升当前工作质量或效率时，使用 InKCre。
---

# 使用 InKCre

如果以往的决定、偏好或实例能帮助当前任务，即使没有明确的搜索请求，也可以查阅。跳过无关检索。

把 Block 和有方向的 Relation 当作证据，保留出处，并区分观察与自己的结论。

## 选择检索方式

- 用 `query` 显式选择 `features`（`lexical`、`semantic` 或二者）比较预计算特征。保留每条结果的分数与理由，同时查看覆盖信息和特征错误。实时 Source 搜索的命中用 `locator` 回溯源内位置。
- 用 `expand_entities` 和 `find_path` 查看图结构。要沿关系为可达 Block 评分，用 `run_retrieval_program` 的 `propagate` 步骤，并保留贡献最大的种子和路径。
- 用检索程序组合 `seed`、`feature`、`propagate`、`expand`、`fuse` 和 `filter`。根据中间结果决定下一步时，记录每次实际操作、输入、实体引用、命中理由，以及预算触顶或回退状态。达到预算时按部分结果解读，并打开重要实体核对。
