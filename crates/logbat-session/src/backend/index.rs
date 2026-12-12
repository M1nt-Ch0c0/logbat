use super::storage::{Blob, Class, Pool, Tree, Weight};
use super::{Error, ReadScope, Result, SourceKey};
use std::sync::Arc;

pub(super) const SLOTS: usize = 256;
const WIDTH: usize = 33;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Record {
    pub source: SourceKey,
    pub start: u64,
    pub end: u64,
    pub term: u8,
    pub sealed: bool,
}
impl Record {
    pub fn after(self) -> u64 {
        self.end + u64::from(self.term)
    }
    fn encode(self, dst: &mut [u8]) {
        for (d, v) in dst[..32].chunks_exact_mut(8).zip([
            self.source.id,
            self.source.generation,
            self.start,
            self.end,
        ]) {
            d.copy_from_slice(&v.to_le_bytes());
        }
        dst[32] = self.term | (u8::from(self.sealed) << 2);
    }
    fn decode(src: &[u8]) -> Self {
        let n = |i: usize| u64::from_le_bytes(src[i..i + 8].try_into().unwrap());
        Self {
            source: SourceKey {
                id: n(0),
                generation: n(8),
            },
            start: n(16),
            end: n(24),
            term: src[32] & 3,
            sealed: src[32] & 4 != 0,
        }
    }
}
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Bits([u64; SLOTS / 64]);
impl Bits {
    pub fn set(&mut self, i: usize, on: bool) {
        let mask = 1 << (i % 64);
        if on {
            self.0[i / 64] |= mask;
        } else {
            self.0[i / 64] &= !mask;
        }
    }
    pub fn has(&self, i: usize) -> bool {
        self.0[i / 64] & (1 << (i % 64)) != 0
    }
    fn count(&self) -> u64 {
        self.0.iter().map(|x| u64::from(x.count_ones())).sum()
    }
    fn before(&self, i: usize) -> u64 {
        self.0[..i / 64]
            .iter()
            .map(|x| u64::from(x.count_ones()))
            .sum::<u64>()
            + u64::from((self.0[i / 64] & ((1 << (i % 64)) - 1)).count_ones())
    }
    fn select(&self, mut rank: u64) -> usize {
        for (n, &word) in self.0.iter().enumerate() {
            let count = u64::from(word.count_ones());
            if rank < count {
                let mut word = word;
                for _ in 0..rank {
                    word &= word - 1;
                }
                return n * 64 + word.trailing_zeros() as usize;
            }
            rank -= count;
        }
        unreachable!()
    }
    pub fn indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(i, &w)| {
            let mut word = w;
            std::iter::from_fn(move || {
                if word == 0 {
                    return None;
                }
                let bit = word.trailing_zeros();
                word &= word - 1;
                Some(i * 64 + bit as usize)
            })
        })
    }
}

#[derive(Clone, Copy)]
enum Encoding {
    Wide,
    Relative { source: SourceKey, base: u64 },
}
impl Encoding {
    fn width(self) -> usize {
        match self {
            Self::Wide => WIDTH,
            Self::Relative { .. } => 9,
        }
    }
    fn decode(self, bytes: &[u8]) -> Record {
        match self {
            Self::Wide => Record::decode(bytes),
            Self::Relative { source, base } => Record {
                source,
                start: base + u64::from(u32::from_le_bytes(bytes[..4].try_into().unwrap())),
                end: base + u64::from(u32::from_le_bytes(bytes[4..8].try_into().unwrap())),
                term: bytes[8] & 3,
                sealed: bytes[8] & 4 != 0,
            },
        }
    }
}
#[derive(Clone)]
pub(super) struct Page {
    pub live: Bits,
    pub kept: Bits,
    pub marks: Bits,
    data: Blob,
    encoding: Encoding,
}
impl Weight for Page {
    fn weights(&self) -> [u64; 2] {
        [self.live.count(), self.kept.count()]
    }
}
impl Page {
    pub fn at(&self, i: usize) -> Result<Record> {
        let mut buf = [0; WIDTH];
        let mut pos = 0;
        let width = self.encoding.width();
        self.data.visit((i * width) as u64, width as u64, |b| {
            buf[pos..pos + b.len()].copy_from_slice(b);
            pos += b.len();
            Ok(())
        })?;
        Ok(self.encoding.decode(&buf))
    }
    fn load(&self, data: &mut [u8; WIDTH * SLOTS]) -> Result<()> {
        let mut pos = 0;
        self.data.visit(0, self.data.len(), |b| {
            data[pos..pos + b.len()].copy_from_slice(b);
            pos += b.len();
            Ok(())
        })?;
        Ok(())
    }
    pub fn visit(
        &self,
        selected: &Bits,
        mut f: impl FnMut(usize, Record) -> Result<()>,
    ) -> Result<()> {
        let mut data = [0; WIDTH * SLOTS];
        self.load(&mut data)?;
        let width = self.encoding.width();
        for slot in selected.indices() {
            f(slot, self.encoding.decode(&data[slot * width..]))?;
        }
        Ok(())
    }
}
fn pack(bytes: &[u8], live: &Bits, pool: &Arc<Pool>) -> Result<(Encoding, Blob)> {
    let mut iter = live
        .indices()
        .map(|i| (i, Record::decode(&bytes[i * WIDTH..])));
    let (_, first) = iter
        .next()
        .expect("a changed page has at least one live row");
    let fits = |r: Record| {
        r.source == first.source
            && r.start >= first.start
            && r.end - first.start <= u64::from(u32::MAX)
    };
    if !fits(first) || !iter.all(|(_, r)| fits(r)) {
        return Ok((Encoding::Wide, pool.blob(bytes, Class::Index)?));
    }
    let mut compact = [0; SLOTS * 9];
    for i in live.indices() {
        let r = Record::decode(&bytes[i * WIDTH..]);
        let dst = &mut compact[i * 9..];
        dst[..4].copy_from_slice(&((r.start - first.start) as u32).to_le_bytes());
        dst[4..8].copy_from_slice(&((r.end - first.start) as u32).to_le_bytes());
        dst[8] = bytes[i * WIDTH + 32];
    }
    Ok((
        Encoding::Relative {
            source: first.source,
            base: first.start,
        },
        pool.blob(&compact[..bytes.len() / WIDTH * 9], Class::Index)?,
    ))
}

#[derive(Default, Clone)]
pub(super) struct Rows {
    pub tree: Tree<Page>,
    pub bookmark_count: u64,
    pub next: u64,
}
impl Rows {
    pub fn len(&self, matches: bool) -> u64 {
        self.tree.total(matches as usize)
    }
    pub fn at(&self, id: u64) -> Result<Option<Record>> {
        let i = id as usize % SLOTS;
        match self.tree.get(id / SLOTS as u64) {
            Some(p) if p.live.has(i) => p.at(i).map(Some),
            _ => Ok(None),
        }
    }
    pub fn id_at(&self, rank: u64, matches: bool) -> Option<u64> {
        self.tree.select(rank, matches as usize).map(|(n, p, k)| {
            n * SLOTS as u64
                + if matches {
                    p.kept.select(k)
                } else {
                    p.live.select(k)
                } as u64
        })
    }
    pub fn rank(&self, id: u64, matches: bool) -> Option<u64> {
        let n = id / SLOTS as u64;
        let i = id as usize % SLOTS;
        let p = self.tree.get(n)?;
        let bits = if matches { &p.kept } else { &p.live };
        bits.has(i)
            .then(|| self.tree.prefix(n, matches as usize) + bits.before(i))
    }
    pub fn kept_before(&self, id: u64) -> u64 {
        let n = id / SLOTS as u64;
        self.tree.prefix(n, 1)
            + self
                .tree
                .get(n)
                .map_or(0, |p| p.kept.before(id as usize % SLOTS))
    }
    pub fn marked(&self, id: u64) -> bool {
        self.tree
            .get(id / SLOTS as u64)
            .is_some_and(|p| p.marks.has(id as usize % SLOTS))
    }
    pub fn set_page(&mut self, n: u64, p: Page, pool: &Arc<Pool>) -> Result<()> {
        self.replace_page(n, (p.live.count() > 0).then_some(p), pool)
    }
    pub fn replace_page(&mut self, n: u64, page: Option<Page>, pool: &Arc<Pool>) -> Result<()> {
        let before = self.tree.get(n).map_or(0, |p| p.marks.count());
        let after = page.as_ref().map_or(0, |p| p.marks.count());
        self.tree.set(n, page, pool)?;
        self.bookmark_count = self.bookmark_count - before + after;
        Ok(())
    }
    /// Resolve a pane rank only at page boundaries. Even a spilled page is
    /// read once. The visitor returns false to stop without touching later rows.
    pub fn scan(
        &self,
        mut rank: u64,
        forward: bool,
        scope: ReadScope,
        id_at: impl Fn(u64) -> Option<u64>,
        mut visit: impl FnMut(u64, Record) -> Result<bool>,
    ) -> Result<()> {
        let mut data = [0; WIDTH * SLOTS];
        while let Some(first) = id_at(rank) {
            let number = first / SLOTS as u64;
            let page = self.tree.get(number).ok_or(Error::Stale)?;
            page.load(&mut data)?;
            let width = page.encoding.width();
            let start = first as usize % SLOTS;
            let count = if forward { SLOTS - start } else { start + 1 };
            for offset in 0..count {
                let i = if forward {
                    start + offset
                } else {
                    start - offset
                };
                let selected = match scope {
                    ReadScope::Full => page.live.has(i),
                    ReadScope::Filtered => page.kept.has(i),
                    ReadScope::Bookmarks => page.marks.has(i),
                    ReadScope::FilteredWithBookmarks => page.kept.has(i) || page.marks.has(i),
                };
                if !selected {
                    if offset == 0 {
                        return Err(Error::Stale);
                    }
                    continue;
                }
                let record = page.encoding.decode(&data[i * width..]);
                if !visit(number * SLOTS as u64 + i as u64, record)? {
                    return Ok(());
                }
                if forward {
                    rank += 1;
                } else if rank > 0 {
                    rank -= 1;
                } else {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
    pub fn visit_pages(&self, mut f: impl FnMut(u64, &Page) -> Result<()>) -> Result<()> {
        let mut rank = 0;
        while let Some((n, p, _)) = self.tree.select(rank, 0) {
            f(n, p)?;
            rank += p.live.count();
        }
        Ok(())
    }
}

// A writer batches changes to the same index page before publishing it.
pub(super) struct Editor {
    pub rows: Rows,
    number: Option<u64>,
    bytes: Vec<u8>,
    live: Bits,
    kept: Bits,
    marks: Bits,
}
impl Editor {
    pub fn new(rows: &Rows) -> Self {
        Self {
            rows: rows.clone(),
            number: None,
            bytes: Vec::new(),
            live: Bits::default(),
            kept: Bits::default(),
            marks: Bits::default(),
        }
    }
    pub fn put(&mut self, id: u64, row: Record, kept: bool, pool: &Arc<Pool>) -> Result<()> {
        let n = id / SLOTS as u64;
        let i = id as usize % SLOTS;
        if self.number != Some(n) {
            self.flush(pool)?;
            self.number = Some(n);
            if let Some(p) = self.rows.tree.get(n) {
                self.live = p.live.clone();
                self.kept = p.kept.clone();
                self.marks = p.marks.clone();
                self.bytes
                    .resize(p.data.len() as usize / p.encoding.width() * WIDTH, 0);
                p.visit(&p.live, |i, r| {
                    r.encode(&mut self.bytes[i * WIDTH..]);
                    Ok(())
                })?;
            }
        }
        if self.bytes.len() < (i + 1) * WIDTH {
            self.bytes.resize((i + 1) * WIDTH, 0);
        }
        row.encode(&mut self.bytes[i * WIDTH..(i + 1) * WIDTH]);
        self.live.set(i, true);
        self.kept.set(i, kept);
        if id >= self.rows.next {
            self.rows.next = id.checked_add(1).ok_or(Error::Overflow)?;
        }
        Ok(())
    }
    pub fn flush(&mut self, pool: &Arc<Pool>) -> Result<()> {
        if let Some(n) = self.number.take() {
            let (encoding, data) = pack(&self.bytes, &self.live, pool)?;
            let p = Page {
                data,
                encoding,
                live: std::mem::take(&mut self.live),
                kept: std::mem::take(&mut self.kept),
                marks: std::mem::take(&mut self.marks),
            };
            self.rows.set_page(n, p, pool)?;
            self.bytes.clear();
        }
        Ok(())
    }
}

#[derive(Default, Clone)]
pub(super) struct Raw {
    parts: Tree<Blob>,
    next: u64,
    pub base: u64,
    pub end: u64,
}
impl Raw {
    pub fn starting(base: u64) -> Self {
        Self {
            base,
            end: base,
            ..Self::default()
        }
    }
    pub fn append(&mut self, bytes: &[u8], pool: &Arc<Pool>) -> Result<()> {
        let max = pool.limits().segment;
        let mut rest = bytes;
        // Merge the short last segment to avoid one directory entry per tiny write.
        if let Some(last) = self.next.checked_sub(1).and_then(|n| self.parts.get(n)) {
            let room = max.saturating_sub(last.len() as usize);
            if room > 0 && !rest.is_empty() {
                let take = room.min(rest.len());
                let _work = pool.reserve(Class::Working, last.len() + take as u64)?;
                let mut combined = Vec::with_capacity(last.len() as usize + take);
                last.visit(0, last.len(), |b| {
                    combined.extend_from_slice(b);
                    Ok(())
                })?;
                combined.extend_from_slice(&rest[..take]);
                self.parts.set(
                    self.next - 1,
                    Some(pool.blob(&combined, Class::Payload)?),
                    pool,
                )?;
                rest = &rest[take..];
            }
        }
        for part in rest.chunks(max) {
            self.parts
                .set(self.next, Some(pool.blob(part, Class::Payload)?), pool)?;
            self.next = self.next.checked_add(1).ok_or(Error::Overflow)?;
        }
        self.end = self
            .end
            .checked_add(bytes.len() as u64)
            .ok_or(Error::Overflow)?;
        Ok(())
    }
    pub fn slice(&self, start: u64, end: u64) -> Option<super::storage::Borrowed<'_>> {
        if start < self.base || end > self.end || end < start {
            return None;
        }
        if start == end {
            return None;
        }
        let (_, part, offset) = self.parts.select(start - self.base, 0)?;
        part.slice(offset, end - start)
    }
    pub fn visit(
        &self,
        start: u64,
        end: u64,
        mut f: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        if start > end {
            return Err(Error::invalid("inverted source range"));
        }
        if start < self.base {
            return Err(Error::MissingRange {
                start,
                end: end.min(self.base),
            });
        }
        if end > self.end {
            return Err(Error::MissingRange {
                start: start.max(self.end),
                end,
            });
        }
        let mut pos = start;
        while pos < end {
            let (_, part, off) = self
                .parts
                .select(pos - self.base, 0)
                .ok_or(Error::MissingRange { start: pos, end })?;
            let n = (part.len() - off).min(end - pos);
            part.visit(off, n, &mut f)?;
            pos += n;
        }
        Ok(())
    }
    pub fn discard_before(&mut self, end: u64, pool: &Arc<Pool>) -> Result<()> {
        while let Some((n, b, _)) = self.parts.select(0, 0) {
            if self.base + b.len() > end {
                break;
            }
            self.base += b.len();
            self.parts.set(n, None, pool)?;
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Run {
    pub first: u64,
    pub last: u64,
    pub bytes: u64,
}
impl Weight for Run {
    fn weights(&self) -> [u64; 2] {
        [self.bytes, 0]
    }
}
/// Consecutive global row IDs from one source share one offset-index entry.
#[derive(Clone, Default)]
pub(super) struct OffsetIndex {
    tree: Tree<Run>,
    next: u64,
    base: u64,
}
impl OffsetIndex {
    pub fn starting(base: u64) -> Self {
        Self {
            base,
            ..Self::default()
        }
    }
    pub fn extend_run(&mut self, id: u64, end_id: u64, bytes: u64, pool: &Arc<Pool>) -> Result<()> {
        if let Some(n) = self.next.checked_sub(1) {
            if let Some(last) = self.tree.get(n) {
                if id == last.last || last.last.checked_add(1) == Some(id) {
                    let r = Run {
                        first: last.first,
                        last: end_id,
                        bytes: last.bytes.checked_add(bytes).ok_or(Error::Overflow)?,
                    };
                    return self.tree.set(n, Some(r), pool);
                }
            }
        }
        self.tree.set(
            self.next,
            Some(Run {
                first: id,
                last: end_id,
                bytes,
            }),
            pool,
        )?;
        self.next += 1;
        Ok(())
    }
    pub fn locate(&self, offset: u64, rows: &Rows) -> Result<Option<u64>> {
        let Some((_, r, _)) = offset
            .checked_sub(self.base)
            .and_then(|p| self.tree.select(p, 0))
        else {
            return Ok(None);
        };
        let (mut lo, mut hi) = (r.first, r.last);
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            match rows.at(mid)? {
                Some(row) if offset < row.start => {
                    if mid == 0 {
                        break;
                    }
                    hi = mid - 1;
                }
                Some(row) if offset < row.after() => return Ok(Some(mid)),
                _ => lo = mid + 1,
            }
        }
        Ok(None)
    }
    pub fn discard_before(&mut self, offset: u64, pool: &Arc<Pool>) -> Result<()> {
        while let Some((n, r, _)) = self.tree.select(0, 0) {
            if self.base + r.bytes > offset {
                break;
            }
            self.base += r.bytes;
            self.tree.set(n, None, pool)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Limits, Storage};
    #[test]
    fn relative_and_wide_source_offsets_above_four_gib() {
        let pool = Pool::new(Storage::Memory, Limits::default()).unwrap();
        let base = 1u64 << 34;
        let source = SourceKey {
            id: 9,
            generation: 2,
        };
        for delta in [42, (1u64 << 32) + 42] {
            let r = Record {
                source,
                start: base,
                end: base + delta,
                term: 2,
                sealed: true,
            };
            let mut editor = Editor::new(&Rows::default());
            let id = (1u64 << 32) + 77;
            editor.put(id, r, true, &pool).unwrap();
            editor.flush(&pool).unwrap();
            let p = editor.rows.tree.get(id / SLOTS as u64).unwrap();
            assert_eq!(
                matches!(p.encoding, Encoding::Wide),
                delta > u64::from(u32::MAX)
            );
            assert_eq!(editor.rows.at(id).unwrap(), Some(r));
            assert_eq!(editor.rows.id_at(0, true), Some(id));
            let mut ix = OffsetIndex::starting(base);
            ix.extend_run(id, id, delta + 2, &pool).unwrap();
            assert_eq!(ix.locate(base + delta + 1, &editor.rows).unwrap(), Some(id));
            assert_eq!(ix.locate(base + delta + 2, &editor.rows).unwrap(), None);
        }
    }
}
