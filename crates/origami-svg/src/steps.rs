//! `data-steps` 语法解析（契约 03 §1.2 / §1.4）。
//!
//! 语法：`1:0.5,4:-0.5` —— 步号:角度，多个 step 用 `,` 分隔。
//! 步号正整数、严格递增（允许跳号）；角度值域 [-1,1]，超界 clamp 并报 warning。

use crate::ParseError;
use origami_core::types::Step;

/// 一条解析问题（错误或警告），带定位信息，供 app 层写日志面板。
#[derive(Debug, Clone, PartialEq)]
pub struct ParseIssue {
    pub code: ParseError,
    pub message: String,
}

impl ParseIssue {
    pub fn error(code: ParseError, message: impl Into<String>) -> Self {
        ParseIssue {
            code,
            message: message.into(),
        }
    }
}

/// 解析结果：成功值 + 警告列表（clamp / 兜底等不阻断的问题）。
#[derive(Debug, Clone, PartialEq)]
pub struct ParseReport<T> {
    pub value: T,
    pub warnings: Vec<ParseIssue>,
}

impl<T> ParseReport<T> {
    pub fn new(value: T) -> Self {
        ParseReport {
            value,
            warnings: Vec::new(),
        }
    }
}

/// 解析单条 `data-steps` 字符串。
///
/// - 语法错误 / 步号非递增 → `Err`（阻断该折痕，契约 §4）。
/// - 角度超界 → clamp 到 ±1，记入 `warnings`，不阻断（§1.5-4）。
pub fn parse_steps(input: &str) -> Result<ParseReport<Vec<Step>>, ParseIssue> {
    let input = input.trim();
    if input.is_empty() {
        return Err(ParseIssue::error(
            ParseError::StepsSyntax,
            "data-steps 为空".to_owned(),
        ));
    }

    let mut steps: Vec<Step> = Vec::new();
    let mut warnings: Vec<ParseIssue> = Vec::new();

    for (idx, raw_seg) in input.split(',').enumerate() {
        let seg = raw_seg.trim();
        if seg.is_empty() {
            return Err(ParseIssue::error(
                ParseError::StepsSyntax,
                format!("第 {} 段为空", idx + 1),
            ));
        }

        let mut parts = seg.split(':');
        let step_no_str = parts.next().map(str::trim).unwrap_or("");
        let value_str = parts.next().map(str::trim).unwrap_or("");
        // 多余的 ':'（如 "1:0.5:2"）视为语法错误。
        if parts.next().is_some() {
            return Err(ParseIssue::error(
                ParseError::StepsSyntax,
                format!("第 {} 段 \"{}\" 含多余的 ':'", idx + 1, seg),
            ));
        }

        let step_no: i32 = step_no_str.parse().map_err(|_| {
            ParseIssue::error(
                ParseError::StepsSyntax,
                format!("第 {} 段步号 \"{}\" 不是正整数", idx + 1, step_no_str),
            )
        })?;
        if step_no < 1 {
            return Err(ParseIssue::error(
                ParseError::StepsSyntax,
                format!("第 {} 段步号 {} < 1", idx + 1, step_no),
            ));
        }

        let mut value: f32 = value_str.parse().map_err(|_| {
            ParseIssue::error(
                ParseError::StepsSyntax,
                format!("第 {} 段角度 \"{}\" 不是数字", idx + 1, value_str),
            )
        })?;
        if !value.is_finite() {
            return Err(ParseIssue::error(
                ParseError::StepsSyntax,
                format!("第 {} 段角度 \"{}\" 非有限数", idx + 1, value_str),
            ));
        }

        // 严格递增（允许跳号，契约 §1.5-2）。
        if let Some(prev) = steps.last() {
            if step_no <= prev.step_no {
                return Err(ParseIssue::error(
                    ParseError::StepsOrder,
                    format!(
                        "步号 {} 未严格递增（前一步为 {}）",
                        step_no, prev.step_no
                    ),
                ));
            }
        }

        // 超界 clamp + warning（§1.5-4）。
        if value < -1.0 || value > 1.0 {
            let clamped = value.clamp(-1.0, 1.0);
            warnings.push(ParseIssue::error(
                ParseError::StepsValueClamp,
                format!("step {}: value {} 超界，clamped to {}", step_no, value, clamped),
            ));
            value = clamped;
        }

        steps.push(Step {
            step_no,
            value,
            angle_deg: value.abs() * 180.0,
        });
    }

    Ok(ParseReport {
        value: steps,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_two_steps() {
        let r = parse_steps("1:0.5,4:-0.5").unwrap();
        assert!(r.warnings.is_empty());
        assert_eq!(r.value.len(), 2);
        assert_eq!(r.value[0].step_no, 1);
        assert_eq!(r.value[0].value, 0.5);
        assert_eq!(r.value[0].angle_deg, 90.0);
        assert_eq!(r.value[1].step_no, 4);
        assert_eq!(r.value[1].value, -0.5);
        assert_eq!(r.value[1].angle_deg, 90.0);
    }

    #[test]
    fn skip_step_numbers_allowed() {
        let r = parse_steps("1:0.5, 5:-0.5").unwrap();
        assert_eq!(r.value.len(), 2);
        assert_eq!(r.value[1].step_no, 5);
    }

    #[test]
    fn clamp_warning_not_blocking() {
        let r = parse_steps("2:1.5").unwrap();
        assert_eq!(r.value[0].value, 1.0);
        assert_eq!(r.value[0].angle_deg, 180.0);
        assert_eq!(r.warnings.len(), 1);
        assert_eq!(r.warnings[0].code, ParseError::StepsValueClamp);
    }

    #[test]
    fn clamp_negative() {
        let r = parse_steps("1:-3").unwrap();
        assert_eq!(r.value[0].value, -1.0);
        assert_eq!(r.warnings.len(), 1);
    }

    #[test]
    fn zero_value_no_fold() {
        let r = parse_steps("1:0").unwrap();
        assert_eq!(r.value[0].value, 0.0);
        assert_eq!(r.value[0].angle_deg, 0.0);
        assert!(r.warnings.is_empty());
    }

    #[test]
    fn syntax_empty_input() {
        let e = parse_steps("").unwrap_err();
        assert_eq!(e.code, ParseError::StepsSyntax);
    }

    #[test]
    fn syntax_missing_colon() {
        let e = parse_steps("1").unwrap_err();
        assert_eq!(e.code, ParseError::StepsSyntax);
    }

    #[test]
    fn syntax_bad_step_no() {
        let e = parse_steps("x:0.5").unwrap_err();
        assert_eq!(e.code, ParseError::StepsSyntax);
    }

    #[test]
    fn syntax_zero_step_no() {
        let e = parse_steps("0:0.5").unwrap_err();
        assert_eq!(e.code, ParseError::StepsSyntax);
    }

    #[test]
    fn syntax_bad_value() {
        let e = parse_steps("1:abc").unwrap_err();
        assert_eq!(e.code, ParseError::StepsSyntax);
    }

    #[test]
    fn syntax_extra_colon() {
        let e = parse_steps("1:0.5:2").unwrap_err();
        assert_eq!(e.code, ParseError::StepsSyntax);
    }

    #[test]
    fn order_duplicate() {
        let e = parse_steps("1:0.5,1:0.3").unwrap_err();
        assert_eq!(e.code, ParseError::StepsOrder);
    }

    #[test]
    fn order_descending() {
        let e = parse_steps("3:0.5,2:0.3").unwrap_err();
        assert_eq!(e.code, ParseError::StepsOrder);
    }
}
