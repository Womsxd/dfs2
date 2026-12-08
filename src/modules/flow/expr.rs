use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::FlowCond;

/// flow 条件表达式：用 `!`、`&&`、`||` 与括号组合若干 [`FlowCond`]。
///
/// 叶子沿用条件本身的原生写法（`cnip true`、`geoip 电信`、`size > 1MB`），表达式只负责组合，
/// 不引入新的条件语义。优先级为 `!` > `&&` > `||`；比较符 `!=` 属于叶子内部，不会被当作取反。
#[derive(Debug, Clone, PartialEq)]
pub enum FlowExpr {
    Cond(FlowCond),
    Not(Box<FlowExpr>),
    And(Vec<FlowExpr>),
    Or(Vec<FlowExpr>),
}

impl FlowExpr {
    /// 叶子条件显式引用的服务器 ID，供 `dfs2 validate` 检查未定义节点名。
    pub fn referenced_server_ids(&self) -> Vec<&str> {
        let mut ids = Vec::new();
        self.collect_server_ids(&mut ids);
        ids
    }

    fn collect_server_ids<'a>(&'a self, ids: &mut Vec<&'a str>) {
        match self {
            FlowExpr::Cond(cond) => {
                if let Some(id) = cond.referenced_server_id() {
                    ids.push(id);
                }
            }
            FlowExpr::Not(inner) => inner.collect_server_ids(ids),
            FlowExpr::And(items) | FlowExpr::Or(items) => {
                for item in items {
                    item.collect_server_ids(ids);
                }
            }
        }
    }
}

/// 递归下降解析器。叶子一直读到顶层的 `&&`、`||`、`(`、`)` 为止：现有条件里不会出现这些记号，
/// 因此叶子边界无歧义。
struct Parser<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.input[self.pos..]
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.rest().chars().next() {
            if !c.is_whitespace() {
                break;
            }
            self.pos += c.len_utf8();
        }
    }

    fn is_eof(&self) -> bool {
        self.rest().is_empty()
    }

    fn parse_or(&mut self) -> Result<FlowExpr, String> {
        let mut items = vec![self.parse_and()?];
        loop {
            self.skip_ws();
            if !self.rest().starts_with("||") {
                break;
            }
            self.pos += 2;
            items.push(self.parse_and()?);
        }
        Ok(if items.len() == 1 {
            items.pop().expect("single item")
        } else {
            FlowExpr::Or(items)
        })
    }

    fn parse_and(&mut self) -> Result<FlowExpr, String> {
        let mut items = vec![self.parse_unary()?];
        loop {
            self.skip_ws();
            if !self.rest().starts_with("&&") {
                break;
            }
            self.pos += 2;
            items.push(self.parse_unary()?);
        }
        Ok(if items.len() == 1 {
            items.pop().expect("single item")
        } else {
            FlowExpr::And(items)
        })
    }

    fn parse_unary(&mut self) -> Result<FlowExpr, String> {
        self.skip_ws();
        if self.rest().starts_with('!') {
            self.pos += 1;
            return Ok(FlowExpr::Not(Box::new(self.parse_unary()?)));
        }
        if self.rest().starts_with('(') {
            self.pos += 1;
            let inner = self.parse_or()?;
            self.skip_ws();
            if !self.rest().starts_with(')') {
                return Err(format!(
                    "flow expression: missing ')' in '{}'",
                    self.input.trim()
                ));
            }
            self.pos += 1;
            return Ok(inner);
        }
        self.parse_cond()
    }

    fn parse_cond(&mut self) -> Result<FlowExpr, String> {
        let start = self.pos;
        while let Some(c) = self.rest().chars().next() {
            if matches!(c, '(' | ')' | '&' | '|') {
                break;
            }
            self.pos += c.len_utf8();
        }
        let text = self.input[start..self.pos].trim();
        if text.is_empty() {
            return Err(format!(
                "flow expression: expected a condition in '{}'",
                self.input.trim()
            ));
        }
        Ok(FlowExpr::Cond(FlowCond::from_str(text)?))
    }
}

impl FromStr for FlowExpr {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut parser = Parser::new(s);
        parser.skip_ws();
        if parser.is_eof() {
            return Err("empty flow expression".to_string());
        }
        let expr = parser.parse_or()?;
        parser.skip_ws();
        if !parser.is_eof() {
            return Err(format!(
                "flow expression: unexpected trailing input at '{}'",
                parser.rest()
            ));
        }
        Ok(expr)
    }
}

impl fmt::Display for FlowExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FlowExpr::Cond(cond) => write!(f, "{cond}"),
            FlowExpr::Not(inner) => {
                if matches!(**inner, FlowExpr::And(_) | FlowExpr::Or(_)) {
                    write!(f, "!({inner})")
                } else {
                    write!(f, "!{inner}")
                }
            }
            FlowExpr::And(items) => {
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        write!(f, " && ")?;
                    }
                    if matches!(item, FlowExpr::Or(_)) {
                        write!(f, "({item})")?;
                    } else {
                        write!(f, "{item}")?;
                    }
                }
                Ok(())
            }
            FlowExpr::Or(items) => {
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        write!(f, " || ")?;
                    }
                    write!(f, "{item}")?;
                }
                Ok(())
            }
        }
    }
}

impl<'de> Deserialize<'de> for FlowExpr {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        FlowExpr::from_str(&s).map_err(serde::de::Error::custom)
    }
}

impl Serialize for FlowExpr {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> FlowExpr {
        FlowExpr::from_str(text).expect("expression parses")
    }

    fn cond(text: &str) -> FlowExpr {
        FlowExpr::Cond(FlowCond::from_str(text).expect("condition parses"))
    }

    #[test]
    fn and_binds_tighter_than_or() {
        assert_eq!(
            parse("cnip true && size > 1MB || internal false"),
            FlowExpr::Or(vec![
                FlowExpr::And(vec![cond("cnip true"), cond("size > 1MB")]),
                cond("internal false"),
            ])
        );
    }

    #[test]
    fn parentheses_override_precedence() {
        assert_eq!(
            parse("cnip true && (size > 1MB || internal false)"),
            FlowExpr::And(vec![
                cond("cnip true"),
                FlowExpr::Or(vec![cond("size > 1MB"), cond("internal false")]),
            ])
        );
    }

    #[test]
    fn negation_applies_to_a_group_or_a_leaf() {
        assert_eq!(
            parse("!(cnip true || size > 1MB)"),
            FlowExpr::Not(Box::new(FlowExpr::Or(vec![
                cond("cnip true"),
                cond("size > 1MB"),
            ])))
        );
        assert_eq!(
            parse("!geoip 电信"),
            FlowExpr::Not(Box::new(cond("geoip 电信")))
        );
    }

    #[test]
    fn comparison_operators_inside_leaves_are_not_negation() {
        assert_eq!(parse("size != 10MB"), cond("size != 10MB"));
        assert_eq!(
            parse("size != 10MB && time >= 09:00:00"),
            FlowExpr::And(vec![cond("size != 10MB"), cond("time >= 09:00:00")])
        );
    }

    #[test]
    fn a_comparison_leaf_can_be_negated() {
        assert_eq!(
            parse("!(size != 10MB)"),
            FlowExpr::Not(Box::new(cond("size != 10MB")))
        );
    }

    #[test]
    fn nested_and_repeated_negation_round_trips() {
        assert_eq!(
            parse("!!cnip true"),
            FlowExpr::Not(Box::new(FlowExpr::Not(Box::new(cond("cnip true")))))
        );
    }

    #[test]
    fn the_long_form_parses_to_the_expected_tree() {
        let text = "cnip true && ((geoip 移动 && ipversion 6) || (size > 1MB && size < 16MB && (!geoip 电信 || (geoip 电信 && ipversion 6 && time >= 09:00:00 && time < 18:00:00))))";
        assert_eq!(
            parse(text),
            FlowExpr::And(vec![
                cond("cnip true"),
                FlowExpr::Or(vec![
                    FlowExpr::And(vec![cond("geoip 移动"), cond("ipversion 6")]),
                    FlowExpr::And(vec![
                        cond("size > 1MB"),
                        cond("size < 16MB"),
                        FlowExpr::Or(vec![
                            FlowExpr::Not(Box::new(cond("geoip 电信"))),
                            FlowExpr::And(vec![
                                cond("geoip 电信"),
                                cond("ipversion 6"),
                                cond("time >= 09:00:00"),
                                cond("time < 18:00:00"),
                            ]),
                        ]),
                    ]),
                ]),
            ])
        );
    }

    /// `Size` 的 Display 会输出带空格的 `977 KiB`，而它的 FromStr 读不回这个形式，所以含 `size`
    /// 叶子的文本往返不保证逐字稳定。这条既有不对称同样存在于 `FlowCond` 的序列化，表达式沿用。
    #[test]
    fn display_stays_stable_across_reparsing_when_leaves_round_trip() {
        let text = "cnip true && (geoip 移动 && ipversion 6 || time >= 09:00:00 && !geoip 电信)";
        let displayed = parse(text).to_string();
        assert_eq!(parse(&displayed).to_string(), displayed);
    }

    #[test]
    fn display_adds_only_the_parentheses_precedence_needs() {
        assert_eq!(
            FlowExpr::Or(vec![
                FlowExpr::And(vec![cond("cnip true"), cond("time >= 09:00:00")]),
                cond("internal false"),
            ])
            .to_string(),
            "cnip true && time >= 09:00:00 || internal false"
        );
        assert_eq!(
            FlowExpr::And(vec![
                cond("cnip true"),
                FlowExpr::Or(vec![cond("time >= 09:00:00"), cond("internal false")]),
            ])
            .to_string(),
            "cnip true && (time >= 09:00:00 || internal false)"
        );
        assert_eq!(
            FlowExpr::Not(Box::new(FlowExpr::And(vec![
                cond("cnip true"),
                cond("time >= 09:00:00"),
            ])))
            .to_string(),
            "!(cnip true && time >= 09:00:00)"
        );
    }

    #[test]
    fn server_references_are_collected_from_every_leaf() {
        let expr = parse("speed cdn_a 5 > 80Mbps && !(server_bw_daily cdn_b < 100GB || cnip true)");
        let mut ids = expr.referenced_server_ids();
        ids.sort_unstable();
        assert_eq!(ids, vec!["cdn_a", "cdn_b"]);
    }

    #[test]
    fn malformed_expressions_are_rejected() {
        for text in [
            "",
            "   ",
            "cnip true &&",
            "&& cnip true",
            "cnip true ||",
            "(cnip true",
            "cnip true)",
            "cnip true & size > 1MB",
            "cnip true | size > 1MB",
            "!",
            "()",
            "bogus_cond true",
        ] {
            assert!(
                FlowExpr::from_str(text).is_err(),
                "'{text}' should be rejected"
            );
        }
    }

    /// 叶子切分到顶层记号为止，叶子内部的词法宽容度与 `rules` 里完全一致：`cnip` 只取第二个词，
    /// 之后的 `cnip false` 被忽略而不是报错。表达式层不收紧这条既有语义。
    #[test]
    fn leaf_parsing_keeps_the_conditions_own_tolerance() {
        assert_eq!(parse("cnip true cnip false"), cond("cnip true"));
    }

    #[test]
    fn deserialization_uses_the_same_parser() {
        let expr: FlowExpr = serde_yaml::from_str("cnip true && !geoip 电信").unwrap();
        assert_eq!(
            expr,
            FlowExpr::And(vec![cond("cnip true"), {
                FlowExpr::Not(Box::new(cond("geoip 电信")))
            }])
        );
        assert_eq!(
            serde_yaml::to_string(&expr).unwrap().trim(),
            "cnip true && !geoip 电信"
        );
    }
}
