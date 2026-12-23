//! origami-svg：SVG 折痕图解析（契约 03 §3.1）。
//!
//! 依赖规则（04 §5.2）：只允许依赖 `origami-core` 的数据结构，禁止依赖渲染 / 应用。
//! 编译目标包含 `wasm32`（M6），因此禁止引入非 WASM 兼容依赖。

mod parse;
mod steps;
mod triangulate;

pub use parse::parse_svg;
pub use steps::{parse_steps, ParseIssue, ParseReport};

/// 解析错误码（契约 03 §1.4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// SVG 语法非法 / 无法解析（阻断）。
    SvgParse,
    /// `data-steps` 语法错误（阻断该折痕）。
    StepsSyntax,
    /// 同折痕步号非递增 / 重复（阻断该折痕）。
    StepsOrder,
    /// 角度值超出 [-1,1]，已 clamp 到 ±1（warning，不阻断）。
    StepsValueClamp,
    /// 找不到黑色轮廓（warning；兜底失败按 `SvgParse` 阻断）。
    NoOutline,
}

impl ParseError {
    /// 错误码字符串（日志用）。
    pub fn code(&self) -> &'static str {
        match self {
            ParseError::SvgParse => "E_SVG_PARSE",
            ParseError::StepsSyntax => "E_STEPS_SYNTAX",
            ParseError::StepsOrder => "E_STEPS_ORDER",
            ParseError::StepsValueClamp => "E_STEPS_VALUE_CLAMP",
            ParseError::NoOutline => "E_NO_OUTLINE",
        }
    }

    /// 级别（契约 §1.4）。
    pub fn is_warning(&self) -> bool {
        matches!(self, ParseError::StepsValueClamp | ParseError::NoOutline)
    }
}