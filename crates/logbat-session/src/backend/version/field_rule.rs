//! Per-field conditions used by the client. The v1 query grammar is unchanged.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ReadField {
    Raw,
    Message,
    Tag,
    Pid,
    Tid,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldRule {
    pub field: ReadField,
    pub pattern: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub exclude: bool,
}

pub(super) enum Matcher {
    Literal,
    Folded {
        needle: Vec<char>,
        prefix: Vec<usize>,
    },
    Regex(regex::bytes::Regex),
}

pub(super) struct Condition {
    field: ReadField,
    column: Option<usize>,
    index: usize,
    matcher: Matcher,
}

impl Condition {
    pub(super) fn compile(
        index: usize,
        rule: &FieldRule,
        format: &NamedFormat,
        message_column: usize,
        limit: usize,
    ) -> Result<Self> {
        let matcher = Matcher::compile(&rule.pattern, rule.regex, rule.case_sensitive, limit)?;
        let named = |s: &str| {
            format
                .columns
                .iter()
                .position(|c| c.eq_ignore_ascii_case(s))
        };
        let column = match rule.field {
            ReadField::Message => Some(message_column),
            ReadField::Tag => named("Tag"),
            ReadField::Pid => format.spec.pid_at.or_else(|| named("PID")),
            ReadField::Tid => named("TID"),
            ReadField::Raw => None,
        };
        Ok(Self {
            field: rule.field,
            column,
            matcher,
            index,
        })
    }

    pub(super) fn accepts(
        &self,
        plan: &Plan,
        bytes: &[u8],
        fields: &[std::ops::Range<usize>],
    ) -> bool {
        let spec = &plan.rules[self.index];
        let input = match self.field {
            ReadField::Raw => bytes,
            ReadField::Message if fields.len() != plan.settings.format.columns.len() => bytes,
            _ if fields.len() != plan.settings.format.columns.len() => &[],
            _ => self
                .column
                .and_then(|i| fields.get(i))
                .map_or(&[][..], |r| &bytes[r.clone()]),
        };
        self.matcher.matches(&spec.pattern, input) != spec.exclude
    }
}
impl Matcher {
    pub(super) fn heap_bytes(pattern: &str, regex: bool, case_sensitive: bool) -> Result<usize> {
        if regex || case_sensitive {
            return Ok(0);
        }
        let count = pattern.chars().flat_map(char::to_uppercase).count();
        count
            .checked_mul(size_of::<char>() + size_of::<usize>())
            .ok_or(Error::Overflow)
    }
    pub(super) fn compile(
        pattern: &str,
        regex: bool,
        case_sensitive: bool,
        limit: usize,
    ) -> Result<Self> {
        let matcher = if regex {
            let regex = regex::bytes::RegexBuilder::new(pattern)
                .case_insensitive(!case_sensitive)
                .size_limit(limit / 2)
                .dfa_size_limit(limit / 2)
                .build()
                .map_err(|e| Error::invalid(e.to_string()))?;
            Matcher::Regex(regex)
        } else if case_sensitive {
            Matcher::Literal
        } else {
            // LogNote uppercases literals and input, including expansions such
            // as ß -> SS. Precompute a KMP pattern so the row needs no copy.
            let upper = || pattern.chars().flat_map(char::to_uppercase);
            let mut needle = Vec::with_capacity(upper().count());
            needle.extend(upper());
            let mut prefix = vec![0; needle.len()];
            let mut k = 0;
            for i in 1..needle.len() {
                while k > 0 && needle[k] != needle[i] {
                    k = prefix[k - 1];
                }
                if needle[k] == needle[i] {
                    k += 1;
                }
                prefix[i] = k;
            }
            Matcher::Folded { needle, prefix }
        };
        Ok(matcher)
    }
    pub(super) fn matches(&self, pattern: &str, input: &[u8]) -> bool {
        match self {
            Matcher::Regex(re) => re.is_match(input),
            Matcher::Literal => input
                .windows(pattern.len())
                .any(|w| w == pattern.as_bytes()),
            Matcher::Folded { needle, prefix } => {
                let mut k = 0;
                let mut advance = |ch| {
                    while k > 0 && needle[k] != ch {
                        k = prefix[k - 1];
                    }
                    if needle[k] == ch {
                        k += 1;
                    }
                    k == needle.len()
                };
                // The needle has already undergone full Unicode expansion.
                // ASCII input can feed that same automaton one byte at a time.
                if input.is_ascii() {
                    return input
                        .iter()
                        .any(|b| advance(char::from(b.to_ascii_uppercase())));
                }
                input
                    .utf8_chunks()
                    .flat_map(|c| {
                        c.valid()
                            .chars()
                            .chain((!c.invalid().is_empty()).then_some('\u{fffd}'))
                    })
                    .flat_map(char::to_uppercase)
                    .any(advance)
            }
        }
    }
}
