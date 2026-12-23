//! origami-core：折纸折叠求解内核（纯 CPU 逻辑，零外部依赖）。
//!
//! 契约见 `doc/03-数据与接口契约.md` §3.2；算法见 `doc/05-核心算法设计.md`。
//! 依赖规则（04 §5.2）：本 crate 禁止依赖窗口 / GPU / UI / wgpu。

mod fk;
mod kinematics;
mod layer;
pub mod state;
pub mod types;
pub mod validate;

pub use state::{default_base_face, state_at};
pub use validate::validate_vertex;