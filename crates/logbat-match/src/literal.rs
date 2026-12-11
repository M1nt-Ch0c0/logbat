use logbat_types::Error;
use memchr::{memchr2_iter, memmem::Finder};

use crate::util::{has_ascii_letter, rarest_index};

/// 已编译的非空字面量，用于逐行判断是否至少出现一次。
pub struct LiteralMatcher<'a>(Search<'a>);

enum Search<'a> {
    Exact(Finder<'a>),
    Folded { needle: &'a [u8], anchor: usize },
}

impl<'a> LiteralMatcher<'a> {
    pub fn new(needle: &'a [u8], ascii_case_fold: bool) -> Result<Self, Error> {
        if needle.is_empty() {
            return Err(Error::EmptyNeedle);
        }
        let search = if ascii_case_fold && has_ascii_letter(needle) {
            let anchor = rarest_index(needle);
            Search::Folded { needle, anchor }
        } else {
            Search::Exact(Finder::new(needle))
        };
        Ok(Self(search))
    }

    pub fn is_match(&self, hay: &[u8]) -> bool {
        match &self.0 {
            Search::Exact(finder) => finder.find(hay).is_some(),
            Search::Folded { needle, anchor } => {
                let Some(last_start) = hay.len().checked_sub(needle.len()) else {
                    return false;
                };
                let byte = needle[*anchor];
                let candidates = &hay[*anchor..=*anchor + last_start];
                memchr2_iter(
                    byte.to_ascii_lowercase(),
                    byte.to_ascii_uppercase(),
                    candidates,
                )
                .any(|start| hay[start..start + needle.len()].eq_ignore_ascii_case(needle))
            }
        }
    }
}
