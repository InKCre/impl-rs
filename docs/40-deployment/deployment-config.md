# 部署配置

Rust Peer 从数据库的共享部署配置读取检索设置。配置的 schema 与写入由 impl-py 所有。

| 配置 | 类型 | 含义 |
| --- | --- | --- |
| `retrieval.decision_model` | 字符串 | `retrieval` 配置记录中的 `decision_model`。填 Rust AI 执行层识别的模型 ID，例如 `"123"`。空字符串或未配置时按固定规则传导。 |

配置只作用于显式请求 `decision: "model"` 的传导步骤。模型不可用、输出无效或请求达到调用上限时，对该节点使用规则。
