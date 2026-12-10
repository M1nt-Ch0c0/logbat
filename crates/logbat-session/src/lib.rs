//! 对齐 lognote 的后端行为：读入、格式、过滤、查找、书签、触发器。没有界面。
//!
//! 正则是 Rust 引擎，`unicode` 关掉。不是 Java 正则。带 `.[]{}()*+?^$\` 的词才当正则，
//! 其它词是子串。多个词用 `|` 或起来。

mod format;
mod query;
mod session;

pub use format::LogFormat;
pub use session::{Row, Session, Trigger, ViewFilter};
