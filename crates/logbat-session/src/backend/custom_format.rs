use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A delimited desktop format. All column indexes are zero based.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomFormat {
    pub name: String,
    pub delimiter: String,
    /// A missing flag in a saved configuration denotes a literal separator.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delimiter_regex: bool,
    pub columns: Vec<String>,
    pub pid_at: Option<usize>,
    pub level_at: Option<usize>,
    pub message_at: usize,
    pub levels: BTreeMap<String, u8>,
}
impl CustomFormat {
    pub(super) fn named(&self) -> Result<NamedFormat> {
        if self.name.is_empty()
            || self.delimiter.is_empty()
            || self.columns.is_empty()
            || self.columns.len() > 256
            || self.message_at >= self.columns.len()
            || self
                .levels
                .iter()
                .any(|(label, rank)| label.is_empty() || logbat_view::rank(*rank).is_none())
        {
            return Err(Error::invalid(
                "invalid custom delimiter, column, or level mapping",
            ));
        }
        if self.delimiter_regex {
            let expression = regex_syntax::ParserBuilder::new()
                .unicode(false)
                .build()
                .parse(&self.delimiter)
                .map_err(|e| Error::invalid(format!("invalid delimiter regex: {e}")))?;
            if expression.properties().minimum_len() == Some(0) {
                return Err(Error::invalid(
                    "invalid delimiter regex: separator can match zero bytes",
                ));
            }
        }
        let f = NamedFormat::new(
            FormatSpec::regex(
                &self.name,
                if self.delimiter_regex {
                    self.delimiter.clone()
                } else {
                    regex::escape(&self.delimiter)
                },
                self.columns.len(),
                self.level_at,
                self.pid_at,
            ),
            self.columns.clone(),
        );
        f.validate()?;
        Ok(f)
    }
}
