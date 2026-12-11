//! 可嵌入的日志后端。[`Backend`] 管理可同时读取和追加的会话，[`Session`] 提供同步调用。
//! 书签和查找使用稳定行标识，分页使用过滤后的零基位置。
//!
//! ```
//! use logbat_session::backend::{Backend, Options, PageLimits, PageResult, Selection, ViewSpec};
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let dir = tempfile::tempdir()?;
//! let file = dir.path().join("app.log");
//! std::fs::write(&file, b"ready\ntimeout\r\n")?;
//! let backend = Backend::new(Options::default())?;
//! let opened = backend.start_open(&[file], None)?.wait()?;
//! let revision = backend.set_view(opened.session, 1, ViewSpec {
//!     show: "timeout".into(), ..Default::default()
//! })?;
//! let page = backend.page(revision, 0, PageLimits::default())?;
//! assert!(matches!(page, PageResult::Page { rows, .. } if rows[0].columns == ["timeout"]));
//! let output = dir.path().join("filtered.log");
//! backend.start_export(revision, Selection::Filtered, &output)?.wait()?;
//! assert_eq!(std::fs::read(output)?, b"timeout\n");
//! # Ok(()) }
//! ```

mod format;
mod query;
mod session;

pub use format::LogFormat;
pub use session::{Row, Trigger, ViewFilter};
pub mod legacy {
    pub use crate::session::Session;
}
pub use backend::compat::Session;

/// Versioned session API for files, live inputs and archives.
pub mod backend;
pub use backend::Backend;
