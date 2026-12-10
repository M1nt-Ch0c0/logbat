//! 对照方案。每一行内容单独交给 Rust `regex`，不重写引擎。
//!
//! `unicode(false)`，大小写不敏感只按参数打开，因此只折叠 ASCII。
//! `^` / `$` 是这一行内容的首尾。模式里的换行不会把相邻两行拼成一次命中。

use logbat_regex::Rex;
use logbat_types::ByteSpan;

pub struct LineRex {
    re: regex::bytes::Regex,
}

impl Rex for LineRex {
    fn compile(pattern: &str, case_insensitive: bool) -> Result<Self, String> {
        let re = regex::bytes::RegexBuilder::new(pattern)
            .unicode(false)
            .case_insensitive(case_insensitive)
            .build()
            .map_err(|err| err.to_string())?;
        Ok(Self { re })
    }

    fn hits(&self, file: &[u8], lines: &[ByteSpan], out: &mut Vec<u32>) -> Result<(), String> {
        out.clear();
        for (i, span) in lines.iter().enumerate() {
            let line = &file[span.start as usize..span.end as usize];
            if self.re.is_match(line) {
                out.push(i as u32);
            }
        }
        Ok(())
    }
}
