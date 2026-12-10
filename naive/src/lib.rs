//! 十块功能的朴素实现。故意直白、正确、慢。
//!
//! 逐字节前进。不使用 SIMD、memchr、分片、mmap，也不做增量更新。一行可以变成 `String`。

/// 逐字节找 LF。内容区间不含终结符。CRLF 的 CR 不算内容。没有结尾换行的最后一行也要。
pub fn scan(bytes: &[u8]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut start = 0u64;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let mut end = i as u64;
            if end > start && bytes[i - 1] == b'\r' {
                end -= 1;
            }
            out.push((start, end));
            start = (i as u64) + 1;
        }
        i += 1;
    }
    if start < bytes.len() as u64 {
        out.push((start, bytes.len() as u64));
    }
    out
}

/// 很简单的 threadtime。级别是单独一个 V/D/I/W/E/F 字节。解析失败返回 None。不要分配。
pub fn parse_level(line: &[u8]) -> Option<u8> {
    if line.last() == Some(&b'\r') {
        return None;
    }
    let mut i = parse_date(line)?;
    i = parse_time(line, i)?;
    i = skip_spaces(line, i)?;
    i = skip_u32(line, i)?;
    i = skip_spaces(line, i)?;
    i = skip_u32(line, i)?;
    i = skip_spaces(line, i)?;
    let level = *line.get(i)?;
    if !matches!(level, b'V' | b'D' | b'I' | b'W' | b'E' | b'F') {
        return None;
    }
    if !tag_has_colon(line, i + 1) {
        return None;
    }
    Some(level)
}

/// 所有起始偏移，允许重叠。空 needle 返回空。
pub fn find_all(haystack: &[u8], needle: &[u8]) -> Vec<u64> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let last = haystack.len() - needle.len();
    let mut i = 0usize;
    while i <= last {
        let mut same = true;
        let mut j = 0usize;
        while j < needle.len() {
            if haystack[i + j] != needle[j] {
                same = false;
                break;
            }
            j += 1;
        }
        if same {
            out.push(i as u64);
        }
        i += 1;
    }
    out
}

/// 包含为空则都可通过包含；exclude 命中就丢。大小写敏感。行号从 0。
pub fn filter_lines(lines: &[&[u8]], include: &[u8], exclude: &[u8]) -> Vec<u32> {
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if !include.is_empty() && find_all(line, include).is_empty() {
            continue;
        }
        if !exclude.is_empty() && !find_all(line, exclude).is_empty() {
            continue;
        }
        out.push(i as u32);
    }
    out
}

/// 每行内容起点，最后再放一个文件长度哨兵。
pub fn index_starts(bytes: &[u8]) -> Vec<u64> {
    let mut starts = Vec::new();
    for (start, _) in scan(bytes) {
        starts.push(start);
    }
    starts.push(bytes.len() as u64);
    starts
}

/// 逐行 regex，unicode(false)。无效模式返回错误。
pub fn regex_lines(lines: &[&[u8]], pattern: &str) -> Result<Vec<u32>, String> {
    let re = regex::bytes::RegexBuilder::new(pattern)
        .unicode(false)
        .build()
        .map_err(|err| err.to_string())?;
    let mut hits = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if re.is_match(line) {
            hits.push(i as u32);
        }
    }
    Ok(hits)
}

/// 先把所有行收成 Vec<String>，再逐行 contains，返回保留行的起点。
pub fn backend_keep(bytes: &[u8], include: &[u8]) -> Vec<u64> {
    let mut lines = Vec::new();
    let mut starts = Vec::new();
    for (start, end) in scan(bytes) {
        let text = &bytes[start as usize..end as usize];
        lines.push(String::from_utf8_lossy(text).into_owned());
        starts.push(start);
    }
    let needle = String::from_utf8_lossy(include);
    let mut kept = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if needle.is_empty() || line.contains(needle.as_ref()) {
            kept.push(starts[i]);
        }
    }
    kept
}

/// 每次 std::fs::read 整文件，再按 backend_keep 滤。
pub fn follow_reread(path: &std::path::Path, include: &[u8]) -> Result<Vec<u64>, String> {
    let bytes = std::fs::read(path).map_err(|err| err.to_string())?;
    Ok(backend_keep(&bytes, include))
}

/// 和 follow_reread 一样，表示换过滤就整文件重来。
pub fn fuse_refilter(path: &std::path::Path, include: &[u8]) -> Result<Vec<u64>, String> {
    let bytes = std::fs::read(path).map_err(|err| err.to_string())?;
    Ok(backend_keep(&bytes, include))
}

/// 切行、能解析的才留下级别 >= I（I/W/E/F），再做 filter_lines，返回起点。
pub fn pipeline(bytes: &[u8], include: &[u8], exclude: &[u8]) -> Vec<u64> {
    let mut lines = Vec::new();
    let mut starts = Vec::new();
    for (start, end) in scan(bytes) {
        let line = &bytes[start as usize..end as usize];
        let Some(level) = parse_level(line) else {
            continue;
        };
        if !matches!(level, b'I' | b'W' | b'E' | b'F') {
            continue;
        }
        lines.push(line);
        starts.push(start);
    }
    let mut kept = Vec::new();
    for index in filter_lines(&lines, include, exclude) {
        kept.push(starts[index as usize]);
    }
    kept
}

fn parse_date(line: &[u8]) -> Option<usize> {
    if line.get(4) == Some(&b'-') {
        four_digits(line, 0)?;
        if line.get(7) != Some(&b'-') {
            return None;
        }
        let month = two_digits(line, 5)?;
        let day = two_digits(line, 8)?;
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return None;
        }
        if line.get(10) != Some(&b' ') {
            return None;
        }
        Some(11)
    } else {
        if line.get(2) != Some(&b'-') {
            return None;
        }
        let month = two_digits(line, 0)?;
        let day = two_digits(line, 3)?;
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return None;
        }
        if line.get(5) != Some(&b' ') {
            return None;
        }
        Some(6)
    }
}

fn parse_time(line: &[u8], i: usize) -> Option<usize> {
    let hour = two_digits(line, i)?;
    if line.get(i + 2) != Some(&b':') {
        return None;
    }
    let minute = two_digits(line, i + 3)?;
    if line.get(i + 5) != Some(&b':') {
        return None;
    }
    let second = two_digits(line, i + 6)?;
    if line.get(i + 8) != Some(&b'.') {
        return None;
    }
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let mut j = i + 9;
    let mut digits = 0u8;
    while j < line.len() && line[j].is_ascii_digit() {
        if digits == 9 {
            return None;
        }
        digits += 1;
        j += 1;
    }
    if digits == 0 {
        return None;
    }
    Some(j)
}

fn two_digits(line: &[u8], i: usize) -> Option<u8> {
    let a = *line.get(i)?;
    let b = *line.get(i + 1)?;
    if !a.is_ascii_digit() || !b.is_ascii_digit() {
        return None;
    }
    Some((a - b'0') * 10 + (b - b'0'))
}

fn four_digits(line: &[u8], i: usize) -> Option<()> {
    let mut k = 0usize;
    while k < 4 {
        if !line.get(i + k).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        k += 1;
    }
    Some(())
}

fn skip_spaces(line: &[u8], mut i: usize) -> Option<usize> {
    if line.get(i) != Some(&b' ') {
        return None;
    }
    i += 1;
    while line.get(i) == Some(&b' ') {
        i += 1;
    }
    Some(i)
}

fn skip_u32(line: &[u8], mut i: usize) -> Option<usize> {
    if !line.get(i).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let mut value: u32 = 0;
    while i < line.len() && line[i].is_ascii_digit() {
        let digit = u32::from(line[i] - b'0');
        value = value.checked_mul(10)?.checked_add(digit)?;
        i += 1;
    }
    let _ = value;
    Some(i)
}

/// 级别后至少一个空格，标签延伸到第一个冒号。没有冒号就失败。
fn tag_has_colon(line: &[u8], mut i: usize) -> bool {
    if line.get(i) != Some(&b' ') {
        return false;
    }
    i += 1;
    while line.get(i) == Some(&b' ') {
        i += 1;
    }
    while i < line.len() && line[i] != b':' {
        i += 1;
    }
    i < line.len()
}
