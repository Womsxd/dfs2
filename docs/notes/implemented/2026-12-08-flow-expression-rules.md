# flow 条件表达式

Status: implemented

## Problem

`flow` 的命中判定只有两种形状：`rules` 是一串条件配 `mode: and|or` 全合取或全析取，`not` 只能套单个条件。

真实的选点条件常常是混合嵌套的析取范式之外的形状，例如"中国 IP 且（(移动且 IPv6) 或 (1–16MB 且 (非电信 或 电信且IPv6且营业时间)))"。

平铺列表无法表达这种嵌套，只能展开成多条 `FlowItem` 依赖 `break` 串起来；项数随组合数指数增长，且 `!` 套在合取上时无从表达。

## Decision

`FlowItem` 新增 `expr` 字段，承载一个布尔表达式，叶子仍是既有 `FlowCond`。

```yaml
flow:
  - expr: >-
      cnip true && ((geoip 移动 && ipversion 6)
      || (size > 1MB && size < 16MB
      && (!geoip 电信 || (geoip 电信 && ipversion 6 && time >= 09:00:00 && time < 18:00:00))))
    use: [server cdn_a 10, poolize]
```

文法是 `!` > `&&` > `||`，括号分组，叶子一直读到顶层的 `&&`、`||`、`(`、`)` 为止。

[`FlowExpr`](../../../src/modules/flow/expr.rs) 是 AST（`Cond`/`Not`/`And`/`Or`），`FromStr` 为递归下降解析，`Display` 只在优先级需要时补括号，序列化仍是原样字符串，与 `FlowCond` 的做法一致。

`expr` 与 `rules`、`mode`、`insert` 互斥，在 `expand_flow_inserts` 中校验。

命中判定在 `execute_flow_item` 中优先看 `expr`，其求值 `evaluate_expr` 复用 `evaluate_condition`，`&&`/`||` 短路。

`undefined_flow_cond_server_refs` 同时遍历 `rules` 与 `expr` 的叶子，使 `speed`、`server_bw_daily`、`server_bw_minutes` 中的节点名拼写错误在 `dfs2 validate` 中照常告警。

`!` 沿用 `not` 的语义：取反的是叶子的求值结果，因此信息缺失导致的 false（无客户端 IP、无 IPIP 数据、无文件大小）会被翻成 true。

`time` 条件按部署机本地时间判定，窗口不随客户端时区变化。

## Alternatives considered

- 把表达式塞进 `rules`：`rules` 仍是平铺列表，要支持括号就得变成树，等于两套等价写法并存；`mode` 随之失去意义，校验与文档分叉。
- 展开成多条 `FlowItem` 加 `break`：零代码改动，但组合数增长时项数指数膨胀，且合取上的取反无法表达。
- JavaScript 表达式复用 `qjs`：`bw_daily`、`speed` 依赖异步 Redis 读取，qjs 是同步运行时，需预取全部指标或桥接 async，且配置语义退化为脚本，`validate` 无法静态检查。复杂逻辑已有 flow 插件这条路。

## Verification

| 判据 | 结果 |
|---|---|
| `&&` 比 `||` 优先，括号可覆盖 | PASS：`src/modules/flow/expr.rs` 的 `and_binds_tighter_than_or`、`parentheses_override_precedence` |
| 叶子内部的 `!=` 不被当作取反 | PASS：`comparison_operators_inside_leaves_are_not_negation`、`a_comparison_leaf_can_be_negated` |
| 长表达式 `Display` 后重新解析得到同一 AST | PASS：`the_long_form_round_trips_through_display` |
| 非法表达式报错而非 panic | PASS：`malformed_expressions_are_rejected` |
| `expr` 与 `rules`/`mode`/`insert` 互斥 | PASS：`flow_expr_parses_and_is_mutually_exclusive_with_rules_and_mode` |
| 表达式叶子的未定义节点被报告 | PASS：`flow_expr_server_references_are_reported_when_undefined` |
| 求值符合布尔代数与短路 | PASS：`expression_evaluation_matches_boolean_algebra` |
| `expr` 存在时命中判定不看 `rules` | PASS：`expr_takes_precedence_over_rules_for_hit_detection` |

## Consequences

配置多了一种与 `rules` 互斥的写法，学习成本与文档篇幅增加。

表达式只是组合层，没有引入新的条件语义，因此所有既有条件的盲点（信息缺失为 false、`time` 用本地时间、`geoip` 只做子串匹配且依赖 IPIP 库是否含运营商字段）在表达式里原样存在。

`geoip 移动` / `geoip 电信` 能否命中取决于 IPIP 库返回串是否包含这些词，需用真实 IP 验证。
