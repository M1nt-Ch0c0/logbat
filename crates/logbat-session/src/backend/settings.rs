use super::*;

enum ChangeTo {
    Format(NamedFormat, Option<Arc<CustomFormat>>),
    View(ViewSpec, Vec<FieldRule>),
    Find(Find),
    Marks(bool),
    Processes(SourceKey, Arc<HashMap<u32, String>>),
}
impl ChangeTo {
    fn key(&self) -> (u8, Option<SourceKey>) {
        match self {
            Self::Format(..) => (0, None),
            Self::View(..) => (1, None),
            Self::Find(_) => (2, None),
            Self::Marks(_) => (3, None),
            Self::Processes(k, _) => (4, Some(*k)),
        }
    }
    fn prepare(&self, v: &mut Version, request: u64) -> Result<()> {
        request_check(v, self.key(), request)?;
        let mut settings = v.plan.settings.clone();
        let mut custom = v.plan.custom.clone();
        let mut rules = v.plan.rules.as_slice();
        match self {
            Self::Format(f, schema) => {
                settings.format = f.clone();
                custom = schema.clone();
            }
            Self::View(s, fields) => {
                settings.view = s.clone();
                rules = fields;
            }
            Self::Find(f) => settings.find = f.clone(),
            Self::Marks(b) => settings.bookmarks_only = *b,
            Self::Processes(k, t) => {
                v.sources
                    .edit(&v.pool, 0)?
                    .get_mut(k)
                    .ok_or(Error::Stale)?
                    .set_processes(t.clone(), &v.pool)?;
                return Ok(());
            }
        }
        v.plan = Plan::with_schema(settings, rules, custom, &v.pool)?;
        Ok(())
    }
}
struct Rebuild<'a> {
    host: &'a Shared,
    id: u64,
}
impl Drop for Rebuild<'_> {
    fn drop(&mut self) {
        let mut s = self.host.lock();
        s.rebuilds.remove(&self.id);
        self.host.notify(&mut s);
    }
}
impl Backend {
    fn change(&self, id: u64, request: u64, change: ChangeTo) -> Result<Revision> {
        let host = self.shared();
        if matches!(change, ChangeTo::Find(_)) {
            return host.edit(id, |v, _, _| {
                change.prepare(v, request)?;
                v.rev.view += 1;
                Ok((v.rev, true))
            });
        }
        let (base, mut draft, _guard) = {
            let _writer = host.writer.lock().unwrap();
            let base = host.current(id)?;
            let mut draft = (*base).clone();
            change.prepare(&mut draft, request)?;
            let token = next_id()?;
            host.lock().rebuilds.insert(token, (id, 0));
            (base, draft, Rebuild { host, id: token })
        };
        let key = change.key();
        draft.rebuild(key.1, || {
            let current = host.current(id)?;
            if current.requests.get(&key).is_some_and(|r| *r >= request) {
                Err(Error::Stale)
            } else {
                Ok(())
            }
        })?;
        let _writer = host.writer.lock().unwrap();
        let current = host.current(id)?;
        if Arc::ptr_eq(&base, &current) {
            draft.rev.view += 1;
            let rev = draft.rev;
            host.install(&mut host.lock(), draft, Vec::new(), SplitBatch::default())?;
            return Ok(rev);
        }
        let mut publish = (*current).clone();
        change.prepare(&mut publish, request)?;
        if current.rev.view == base.rev.view {
            // Only source data changed. The immutable roots encode the complete
            // ordered result of all admitted appends, removals and tail edits.
            let mut rows = draft.rows;
            current.rows.tree.changed(&base.rows.tree, |n, page| {
                host.check()?;
                if let Some(page) = page {
                    let mut next = page.clone();
                    page.visit(&page.live, |i, r| {
                        if key.1.is_none_or(|src| r.source == src) {
                            next.kept.set(i, publish.keeps(r, page.marks.has(i), None)?);
                        }
                        Ok(())
                    })?;
                    rows.set_page(n, next, &publish.pool)
                } else {
                    rows.replace_page(n, None, &publish.pool)
                }
            })?;
            rows.next = current.rows.next;
            publish.rows = rows;
        } else {
            // An independent setting or bookmark became effective during the scan.
            // Keep it and rebuild against the finite current version under the writer.
            publish.rebuild(key.1, || host.check())?;
        }
        publish.rev.view += 1;
        let revision = publish.rev;
        host.install(&mut host.lock(), publish, Vec::new(), SplitBatch::default())?;
        Ok(revision)
    }
    pub fn set_format(&self, id: u64, request: u64, format: NamedFormat) -> Result<Revision> {
        self.change(id, request, ChangeTo::Format(format, None))
    }
    pub fn set_custom_format(
        &self,
        id: u64,
        request: u64,
        format: CustomFormat,
    ) -> Result<Revision> {
        self.change(
            id,
            request,
            ChangeTo::Format(format.named()?, Some(Arc::new(format))),
        )
    }
    pub fn set_view(&self, id: u64, request: u64, view: ViewSpec) -> Result<Revision> {
        self.set_read_filter(id, request, view, Vec::new())
    }
    /// Apply an AND of client conditions together with a v1 view, atomically.
    pub fn set_read_filter(
        &self,
        id: u64,
        request: u64,
        view: ViewSpec,
        rules: Vec<FieldRule>,
    ) -> Result<Revision> {
        self.change(id, request, ChangeTo::View(view, rules))
    }
    pub fn set_find(&self, id: u64, request: u64, find: Find) -> Result<Revision> {
        self.change(id, request, ChangeTo::Find(find))
    }
    pub fn set_bookmarks_only(&self, id: u64, request: u64, on: bool) -> Result<Revision> {
        self.change(id, request, ChangeTo::Marks(on))
    }
    pub fn set_processes(
        &self,
        id: u64,
        request: u64,
        key: SourceKey,
        table: HashMap<u32, String>,
    ) -> Result<Revision> {
        self.change(id, request, ChangeTo::Processes(key, Arc::new(table)))
    }
}
