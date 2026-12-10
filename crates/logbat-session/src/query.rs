//! 显示、隐藏和查找。普通词是子串，带正则符号的词才编译成正则。`|` 是或。

use regex::bytes::RegexBuilder;

const META: &[u8] = b".[]{}()*+?^$\\";

#[derive(Clone, Debug, Default)]
pub struct Query {
    pub text: String,
    pub case_insensitive: bool,
}

impl Query {
    pub fn matches(&self, line: &[u8]) -> bool {
        if self.text.is_empty() {
            return false;
        }
        self.parts().iter().any(|part| part.hits(line))
    }

    pub fn spans(&self, line: &[u8]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for part in self.parts() {
            part.spans(line, &mut out);
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn parts(&self) -> Vec<Part> {
        if self.text.is_empty() {
            return Vec::new();
        }
        self.text
            .split('|')
            .filter(|s| !s.is_empty())
            .map(|piece| Part::parse(piece, self.case_insensitive))
            .collect()
    }
}

enum Part {
    Literal { needle: Vec<u8>, fold: bool },
    Regex(regex::bytes::Regex),
}

impl Part {
    fn parse(piece: &str, fold: bool) -> Self {
        if piece.bytes().any(|b| META.contains(&b)) {
            let re = RegexBuilder::new(piece)
                .unicode(false)
                .case_insensitive(fold)
                .build();
            match re {
                Ok(re) => Part::Regex(re),
                Err(_) => Part::Literal {
                    needle: piece.as_bytes().to_vec(),
                    fold,
                },
            }
        } else if fold {
            Part::Literal {
                needle: ascii_lower(piece.as_bytes()),
                fold: true,
            }
        } else {
            Part::Literal {
                needle: piece.as_bytes().to_vec(),
                fold: false,
            }
        }
    }

    fn hits(&self, line: &[u8]) -> bool {
        match self {
            Part::Literal { needle, fold: false } => find_sub(line, needle).is_some(),
            Part::Literal { needle, fold: true } => find_sub(&ascii_lower(line), needle).is_some(),
            Part::Regex(re) => re.is_match(line),
        }
    }

    fn spans(&self, line: &[u8], out: &mut Vec<(usize, usize)>) {
        match self {
            Part::Literal { needle, fold: false } => {
                let mut from = 0;
                while let Some(at) = find_sub(&line[from..], needle) {
                    out.push((from + at, from + at + needle.len()));
                    from += at + 1;
                }
            }
            Part::Literal { needle, fold: true } => {
                let folded = ascii_lower(line);
                let mut from = 0;
                while let Some(at) = find_sub(&folded[from..], needle) {
                    out.push((from + at, from + at + needle.len()));
                    from += at + 1;
                }
            }
            Part::Regex(re) => {
                for m in re.find_iter(line) {
                    out.push((m.start(), m.end()));
                }
            }
        }
    }
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn ascii_lower(bytes: &[u8]) -> Vec<u8> {
    bytes
        .iter()
        .map(|b| if b.is_ascii_uppercase() { b + 32 } else { *b })
        .collect()
}
