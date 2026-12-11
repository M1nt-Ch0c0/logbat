use super::{Error, Result};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, Weak};
use tempfile::{NamedTempFile, TempPath};

#[derive(Clone, Debug)]
pub enum Storage {
    Memory,
    /// Spill immutable data and index pages to private temporary files.
    Auto(PathBuf),
    Disk(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Limits {
    pub memory: u64,
    pub disk: u64,
    pub working: u64,
    pub parse_line: u64,
    /// Combined compiled-regex and DFA cache allowance per expression.
    pub regex_bytes: usize,
    /// Per-reader disk window; zero selects direct reads.
    pub read_window: usize,
    pub batch: usize,
    /// Maximum admitted delta while a query rebuilds an older root.
    pub catch_up_bytes: u64,
    pub segment: usize,
    pub page_rows: usize,
    pub page_bytes: usize,
    pub snapshots: usize,
    pub pending_jobs: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory: 256 << 20,
            disk: 4 << 30,
            working: 32 << 20,
            parse_line: 4 << 20,
            regex_bytes: 256 << 10,
            read_window: 64 << 10,
            batch: 64 << 10,
            catch_up_bytes: 1 << 20,
            segment: 64 << 10,
            page_rows: 4096,
            page_bytes: 8 << 20,
            snapshots: 32,
            pending_jobs: 4096,
        }
    }
}

impl Limits {
    fn validate(&self) -> Result<()> {
        if self.batch == 0 || self.segment == 0 || self.page_rows == 0 {
            return Err(Error::invalid(
                "batch, segment and page_rows must be positive",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Default, Clone)]
pub struct Usage {
    pub payload: u64,
    pub index: u64,
    pub directory: u64,
    pub working: u64,
    pub disk: u64,
    pub snapshots: usize,
    /// Disk space reserved for an immutable segment still being written.
    pub reserved_disk: u64,
    pub reserved_memory: u64,
    pub pending_input_bytes: u64,
    pub paused: Vec<super::SourceStatus>,
    pub waiting_for_query: usize,
    pub queued_jobs: usize,
}

impl Usage {
    pub fn memory(&self) -> u64 {
        self.payload + self.index + self.directory + self.working + self.reserved_memory
    }
}

#[derive(Clone, Copy)]
pub(super) enum Class {
    Payload,
    Index,
    Directory,
    Working,
    EngineReservation,
    Disk,
    DiskReservation,
}
struct Ledger {
    usage: Usage,
    limits: Limits,
    archives: std::collections::BTreeMap<PathBuf, u64>,
}
impl Ledger {
    fn release_collected(&mut self) {
        self.archives.retain(|p, size| {
            if matches!(p.try_exists(), Ok(false)) {
                self.usage.disk -= *size;
                false
            } else {
                true
            }
        });
    }
}
pub(super) struct Pool {
    ledger: Mutex<Ledger>,
    storage: Storage,
    candidates: Mutex<VecDeque<Weak<Data>>>,
}
pub(super) struct Charge {
    pool: Arc<Pool>,
    class: Class,
    size: u64,
}
impl std::fmt::Debug for Charge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Allocation")
            .field("bytes", &self.size)
            .finish()
    }
}
pub(super) struct Pin(Arc<Pool>);

impl Drop for Pin {
    fn drop(&mut self) {
        self.0.ledger.lock().unwrap().usage.snapshots -= 1;
    }
}

fn counter(usage: &mut Usage, class: Class) -> &mut u64 {
    match class {
        Class::Payload => &mut usage.payload,
        Class::Index => &mut usage.index,
        Class::Directory => &mut usage.directory,
        Class::Working => &mut usage.working,
        Class::Disk => &mut usage.disk,
        Class::DiskReservation => &mut usage.reserved_disk,
        Class::EngineReservation => &mut usage.reserved_memory,
    }
}

impl Charge {
    pub fn absorb(&mut self, mut other: Self) {
        debug_assert!(Arc::ptr_eq(&self.pool, &other.pool));
        self.size += other.size;
        other.size = 0;
    }
    pub fn grow(&mut self, n: u64) -> Result<()> {
        let mut extra = self.pool.reserve(self.class, n)?;
        self.size += n;
        extra.size = 0;
        Ok(())
    }
}
impl Drop for Charge {
    fn drop(&mut self) {
        *counter(&mut self.pool.ledger.lock().unwrap().usage, self.class) -= self.size;
    }
}

impl Pool {
    pub fn new(storage: Storage, limits: Limits) -> Result<Arc<Self>> {
        limits.validate()?;
        Ok(Arc::new(Self {
            storage,
            candidates: Mutex::default(),
            ledger: Mutex::new(Ledger {
                usage: Usage::default(),
                limits,
                archives: Default::default(),
            }),
        }))
    }
    pub fn limits(&self) -> Limits {
        self.ledger.lock().unwrap().limits.clone()
    }
    pub fn usage(&self) -> Usage {
        let mut g = self.ledger.lock().unwrap();
        g.release_collected();
        g.usage.clone()
    }
    pub fn track_archive(&self, dir: PathBuf, size: u64) -> Result<()> {
        let mut g = self.ledger.lock().unwrap();
        g.release_collected();
        let old = g.archives.get(&dir).copied().unwrap_or(0);
        let total = (g.usage.disk - old)
            .checked_add(size)
            .ok_or(Error::Overflow)?;
        if total.saturating_add(g.usage.reserved_disk) > g.limits.disk {
            return Err(Error::limit("disk", total, g.limits.disk));
        }
        g.archives.insert(dir, size);
        g.usage.disk = total;
        Ok(())
    }
    pub fn publish_archive(&self, dir: PathBuf, table: &mut Charge, segments: &mut Charge) {
        let mut g = self.ledger.lock().unwrap();
        if let Some(old) = g.archives.insert(dir, table.size + segments.size) {
            g.usage.disk -= old;
        }
        table.size = 0;
        segments.size = 0;
    }
    pub fn set_limits(self: &Arc<Self>, limits: Limits) -> Result<()> {
        limits.validate()?;
        loop {
            let used = self.ledger.lock().unwrap().usage.memory();
            if used <= limits.memory || !self.spill_one(limits.disk)? {
                break;
            }
        }
        let mut g = self.ledger.lock().unwrap();
        g.release_collected();
        let u = &g.usage;
        for (resource, used, limit) in [
            ("memory", u.memory(), limits.memory),
            ("disk", u.disk + u.reserved_disk, limits.disk),
            ("working", u.working, limits.working),
            ("snapshots", u.snapshots as u64, limits.snapshots as u64),
        ] {
            if used > limit {
                return Err(Error::limit(resource, used, limit));
            }
        }
        g.limits = limits;
        Ok(())
    }
    pub fn pin(self: &Arc<Self>) -> Result<Pin> {
        let mut g = self.ledger.lock().unwrap();
        if g.usage.snapshots >= g.limits.snapshots {
            return Err(Error::limit(
                "snapshots",
                g.usage.snapshots as u64 + 1,
                g.limits.snapshots as u64,
            ));
        }
        g.usage.snapshots += 1;
        Ok(Pin(self.clone()))
    }
    pub fn reserve(self: &Arc<Self>, class: Class, size: u64) -> Result<Charge> {
        loop {
            match self.try_reserve(class, size) {
                Err(
                    e @ Error::Limit {
                        resource: "memory",
                        limit,
                        ..
                    },
                ) if size <= limit => {
                    if !self.spill_one(self.limits().disk)? {
                        return Err(e);
                    }
                }
                result => return result,
            }
        }
    }
    fn spill_one(self: &Arc<Self>, disk_limit: u64) -> Result<bool> {
        let Storage::Auto(dir) = &self.storage else {
            return Ok(false);
        };
        let count = self.candidates.lock().unwrap().len();
        for _ in 0..count {
            let Some(candidate) = self.candidates.lock().unwrap().pop_front() else {
                break;
            };
            let Some(data) = candidate.upgrade() else {
                continue;
            };
            let Ok(mut body) = data.body.try_write() else {
                self.candidates.lock().unwrap().push_back(candidate);
                continue;
            };
            let Backing::Memory(bytes) = &body.backing else {
                continue;
            };
            if self
                .ledger
                .lock()
                .unwrap()
                .usage
                .disk
                .saturating_add(data.len)
                > disk_limit
            {
                self.candidates.lock().unwrap().push_back(candidate);
                continue;
            }
            let migrated = self.disk_backing(dir, bytes);
            match migrated {
                Ok(next) => {
                    *body = next;
                    return Ok(true);
                }
                Err(e) => {
                    self.candidates.lock().unwrap().push_back(candidate);
                    return Err(e);
                }
            }
        }
        Ok(false)
    }
    fn try_reserve(self: &Arc<Self>, class: Class, size: u64) -> Result<Charge> {
        let mut g = self.ledger.lock().unwrap();
        if matches!(class, Class::Disk | Class::DiskReservation)
            && (g.usage.disk + g.usage.reserved_disk).saturating_add(size) > g.limits.disk
        {
            g.release_collected();
        }
        let (name, used, limit) = if matches!(class, Class::Disk | Class::DiskReservation) {
            ("disk", g.usage.disk + g.usage.reserved_disk, g.limits.disk)
        } else {
            ("memory", g.usage.memory(), g.limits.memory)
        };
        let required = used.checked_add(size).ok_or(Error::Overflow)?;
        if required > limit {
            return Err(Error::limit(name, required, limit));
        }
        if matches!(class, Class::Working) {
            let work = g.usage.working.checked_add(size).ok_or(Error::Overflow)?;
            if work > g.limits.working {
                return Err(Error::limit("working", work, g.limits.working));
            }
        }
        *counter(&mut g.usage, class) += size;
        Ok(Charge {
            pool: self.clone(),
            class,
            size,
        })
    }
    pub fn blob(self: &Arc<Self>, bytes: &[u8], class: Class) -> Result<Blob> {
        let size = bytes.len() as u64;
        let header = self.reserve(
            Class::Directory,
            (size_of::<Data>() + 3 * size_of::<usize>()) as u64,
        )?;
        let body = match &self.storage {
            Storage::Memory => Body {
                charge: self.reserve(class, size)?,
                backing: Backing::Memory(bytes.into()),
            },
            Storage::Auto(dir) => {
                let limits = self.limits();
                let mem = self.ledger.lock().unwrap().usage.memory();
                if mem.saturating_add(size)
                    <= limits
                        .memory
                        .saturating_sub(limits.working.min(limits.memory / 2))
                {
                    match self.try_reserve(class, size) {
                        Ok(charge) => Body {
                            charge,
                            backing: Backing::Memory(bytes.into()),
                        },
                        Err(_) => self.disk_backing(dir, bytes)?,
                    }
                } else {
                    self.disk_backing(dir, bytes)?
                }
            }
            Storage::Disk(dir) => self.disk_backing(dir, bytes)?,
        };
        let remember =
            matches!(self.storage, Storage::Auto(_)) && matches!(body.backing, Backing::Memory(_));
        let blob = Blob(Arc::new(Data {
            body: RwLock::new(body),
            len: size,
            _header: header,
        }));
        if remember {
            let mut queue = self.candidates.lock().unwrap();
            queue.push_back(Arc::downgrade(&blob.0));
            if queue.len() % 512 == 0 {
                queue.retain(|weak| weak.strong_count() != 0);
            }
        }
        Ok(blob)
    }
    fn disk_backing(self: &Arc<Self>, dir: &std::path::Path, bytes: &[u8]) -> Result<Body> {
        let mut charge = self.try_reserve(Class::DiskReservation, bytes.len() as u64)?;
        let result = (|| {
            std::fs::create_dir_all(dir)?;
            let mut tmp = NamedTempFile::new_in(dir)?;
            tmp.write_all(bytes)?;
            tmp.flush()?;
            Ok::<_, std::io::Error>(tmp.into_temp_path())
        })()
        .map_err(|e| Error::io(dir, e))?;
        {
            let mut g = self.ledger.lock().unwrap();
            g.usage.reserved_disk -= charge.size;
            g.usage.disk += charge.size;
            charge.class = Class::Disk;
        }
        Ok(Body {
            backing: Backing::File(result),
            charge,
        })
    }
}

enum Backing {
    Memory(Box<[u8]>),
    File(TempPath),
}
struct Body {
    backing: Backing,
    #[allow(dead_code)]
    charge: Charge,
}
struct Data {
    body: RwLock<Body>,
    len: u64,
    _header: Charge,
}
pub(super) struct Borrowed<'a> {
    body: RwLockReadGuard<'a, Body>,
    range: std::ops::Range<usize>,
}
impl std::ops::Deref for Borrowed<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match &self.body.backing {
            Backing::Memory(b) => &b[self.range.clone()],
            _ => unreachable!(),
        }
    }
}
#[derive(Clone)]
pub(super) struct Blob(Arc<Data>);
impl Blob {
    pub fn len(&self) -> u64 {
        self.0.len
    }
    pub fn slice(&self, offset: u64, len: u64) -> Option<Borrowed<'_>> {
        let end = offset.checked_add(len)?;
        if end > self.len() {
            return None;
        }
        let body = self.0.body.read().unwrap();
        if !matches!(body.backing, Backing::Memory(_)) {
            return None;
        }
        Some(Borrowed {
            body,
            range: offset as usize..end as usize,
        })
    }
    pub fn visit(
        &self,
        offset: u64,
        len: u64,
        mut f: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        if offset.checked_add(len).ok_or(Error::Overflow)? > self.len() {
            return Err(Error::invalid("invalid segment range"));
        }
        match &self.0.body.read().unwrap().backing {
            Backing::Memory(b) => f(&b[offset as usize..(offset + len) as usize]),
            Backing::File(path) => {
                let mut file = File::open(path).map_err(|e| Error::io(path, e))?;
                file.seek(SeekFrom::Start(offset))
                    .map_err(|e| Error::io(path, e))?;
                let mut remaining = len;
                let mut buf = [0; 8192];
                while remaining > 0 {
                    let n = remaining.min(buf.len() as u64) as usize;
                    file.read_exact(&mut buf[..n])
                        .map_err(|e| Error::io(path, e))?;
                    f(&buf[..n])?;
                    remaining -= n as u64;
                }
                Ok(())
            }
        }
    }
}

// Persistent binary page directory. Subtree totals support rank/select for
// live rows, matches and source byte ranges without materializing a vector of ids.
pub(super) trait Weight: Clone {
    fn weights(&self) -> [u64; 2];
}
impl Weight for Blob {
    fn weights(&self) -> [u64; 2] {
        [self.len(), 0]
    }
}
struct Node<T> {
    counts: [u64; 2],
    kind: Kind<T>,
    _allocation: Charge,
}
enum Kind<T> {
    Leaf(T),
    Branch([Link<T>; 2]),
}
type Link<T> = Option<Arc<Node<T>>>;
#[derive(Clone)]
pub(super) struct Tree<T> {
    root: Link<T>,
    depth: u32,
}
impl<T> Default for Tree<T> {
    fn default() -> Self {
        Self {
            root: None,
            depth: 0,
        }
    }
}
fn counts<T>(n: &Link<T>) -> [u64; 2] {
    n.as_ref().map_or([0, 0], |n| n.counts)
}

impl<T: Weight> Tree<T> {
    /// Diff two persistent roots. Unchanged subtrees are skipped by identity.
    pub fn changed(
        &self,
        old: &Self,
        mut emit: impl FnMut(u64, Option<&T>) -> Result<()>,
    ) -> Result<()> {
        type Ref<'a, T> = Option<&'a Node<T>>;
        fn walk<T>(
            a: Ref<'_, T>,
            ad: u32,
            b: Ref<'_, T>,
            bd: u32,
            pos: u64,
            emit: &mut impl FnMut(u64, Option<&T>) -> Result<()>,
        ) -> Result<()> {
            if a.is_none() && b.is_none() {
                return Ok(());
            }
            if ad == bd && a.zip(b).is_some_and(|(a, b)| std::ptr::eq(a, b)) {
                return Ok(());
            }
            if ad == 0 && bd == 0 {
                let next = a.map(|n| match &n.kind {
                    Kind::Leaf(v) => v,
                    _ => unreachable!(),
                });
                return emit(pos, next);
            }
            let depth = ad.max(bd);
            for side in 0..2 {
                fn child<T>(n: Ref<'_, T>, d: u32, depth: u32, side: usize) -> (Ref<'_, T>, u32) {
                    if d < depth {
                        return (if side == 0 { n } else { None }, d);
                    }
                    let node = n.and_then(|n| match &n.kind {
                        Kind::Branch(c) => c[side].as_deref(),
                        _ => None,
                    });
                    (node, d - 1)
                }
                let (ac, adc) = child(a, ad, depth, side);
                let (bc, bdc) = child(b, bd, depth, side);
                walk(ac, adc, bc, bdc, pos + ((side as u64) << (depth - 1)), emit)?;
            }
            Ok(())
        }
        walk(
            self.root.as_deref(),
            self.depth,
            old.root.as_deref(),
            old.depth,
            0,
            &mut emit,
        )
    }
    pub fn total(&self, axis: usize) -> u64 {
        counts(&self.root)[axis]
    }
    pub fn get(&self, pos: u64) -> Option<&T> {
        if self.depth < 64 && pos >> self.depth != 0 {
            return None;
        }
        let mut node = self.root.as_deref()?;
        let mut depth = self.depth;
        while let Kind::Branch(children) = &node.kind {
            depth -= 1;
            node = children[((pos >> depth) & 1) as usize].as_deref()?;
        }
        match &node.kind {
            Kind::Leaf(val) => Some(val),
            _ => unreachable!(),
        }
    }
    pub fn select(&self, mut rank: u64, axis: usize) -> Option<(u64, &T, u64)> {
        let mut node = self.root.as_deref()?;
        if rank >= node.counts[axis] {
            return None;
        }
        let mut index = 0;
        while let Kind::Branch(children) = &node.kind {
            let left = counts(&children[0])[axis];
            let side = usize::from(rank >= left);
            if side == 1 {
                rank -= left;
            }
            index = index * 2 + side as u64;
            node = children[side].as_deref()?;
        }
        match &node.kind {
            Kind::Leaf(val) => Some((index, val, rank)),
            _ => unreachable!(),
        }
    }
    pub fn prefix(&self, pos: u64, axis: usize) -> u64 {
        if self.depth < 64 && pos >> self.depth != 0 {
            return self.total(axis);
        }
        let mut rank = 0;
        let mut node = &self.root;
        for d in (0..self.depth).rev() {
            let Some(n) = node else { break };
            let Kind::Branch(c) = &n.kind else { break };
            let side = ((pos >> d) & 1) as usize;
            if side == 1 {
                rank += counts(&c[0])[axis];
            }
            node = &c[side];
        }
        rank
    }
    pub fn set(&mut self, pos: u64, value: Option<T>, pool: &Arc<Pool>) -> Result<()> {
        fn make<T>(kind: Kind<T>, counts: [u64; 2], pool: &Arc<Pool>) -> Result<Link<T>> {
            let charge = pool.reserve(
                Class::Directory,
                (size_of::<Node<T>>() + 2 * size_of::<usize>()) as u64,
            )?;
            Ok(Some(Arc::new(Node {
                kind,
                counts,
                _allocation: charge,
            })))
        }
        fn branch<T>(c: [Link<T>; 2], pool: &Arc<Pool>) -> Result<Link<T>> {
            if c.iter().all(Option::is_none) {
                return Ok(None);
            }
            let a = counts(&c[0]);
            let b = counts(&c[1]);
            make(
                Kind::Branch(c),
                [
                    a[0].checked_add(b[0]).ok_or(Error::Overflow)?,
                    a[1].checked_add(b[1]).ok_or(Error::Overflow)?,
                ],
                pool,
            )
        }
        fn put<T: Weight>(
            n: &Link<T>,
            d: u32,
            pos: u64,
            v: Option<T>,
            pool: &Arc<Pool>,
        ) -> Result<Link<T>> {
            if d == 0 {
                return match v {
                    Some(v) => {
                        let w = v.weights();
                        make(Kind::Leaf(v), w, pool)
                    }
                    None => Ok(None),
                };
            }
            let mut c = match n.as_deref().map(|n| &n.kind) {
                Some(Kind::Branch(c)) => c.clone(),
                _ => [None, None],
            };
            let side = ((pos >> (d - 1)) & 1) as usize;
            c[side] = put(&c[side], d - 1, pos, v, pool)?;
            branch(c, pool)
        }
        let mut root = self.root.clone();
        let mut depth = self.depth;
        while depth < 64 - pos.leading_zeros() {
            root = branch([root, None], pool)?;
            depth += 1;
        }
        self.root = put(&root, depth, pos, value, pool)?;
        self.depth = depth;
        Ok(())
    }
}
