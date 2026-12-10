//! 三个候选共用的行界状态机。搜索方式不同，断行规则只有这一份。
//! 测试里的 oracle 不调用这里，避免用基线给自己出题。

use logbat_types::{ByteOffset, LineSpan, ScanState};

pub(crate) struct ScanAcc<'a> {
    base: ByteOffset,
    end: ByteOffset,
    line_start: ByteOffset,
    carry_cr: bool,
    partial_in: Option<ByteOffset>,
    out: &'a mut Vec<LineSpan>,
}

impl<'a> ScanAcc<'a> {
    pub(crate) fn new(
        base: ByteOffset,
        buf_len: usize,
        state: ScanState,
        out: &'a mut Vec<LineSpan>,
    ) -> Self {
        debug_assert!(
            !state.prev_was_cr || state.partial_start.is_some(),
            "prev_was_cr 意味着半行还没结束"
        );
        Self {
            base,
            end: base + buf_len as u64,
            line_start: state.partial_start.unwrap_or(base),
            carry_cr: state.prev_was_cr,
            partial_in: state.partial_start,
            out,
        }
    }

    /// 刚扫过的字节不是 CR 也不是 LF。空区间不改变 `carry_cr`。
    #[inline(always)]
    pub(crate) fn ordinary_span(&mut self, from: ByteOffset, to: ByteOffset) {
        if from < to {
            self.carry_cr = false;
        }
    }

    #[inline(always)]
    pub(crate) fn cr(&mut self) {
        self.carry_cr = true;
    }

    /// `at` 是这个 LF 的绝对偏移。前面紧挨着的 CR（含上一块最后一个字节）合成 CRLF。
    #[inline(always)]
    pub(crate) fn lf(&mut self, at: ByteOffset) {
        let cr = self.carry_cr;
        let term = if cr { 2 } else { 1 };
        if cr {
            debug_assert!(at > 0, "prev_was_cr 蕴含 CR 在 at - 1，且 base > 0");
        }
        let content_end = at - u64::from(cr);
        self.out
            .push(LineSpan::new(self.line_start, content_end, term));
        self.line_start = at + 1;
        self.carry_cr = false;
    }

    pub(crate) fn finish(self, eof: bool) -> ScanState {
        let buf_empty = self.base == self.end;
        let open = self.line_start < self.end || (buf_empty && self.partial_in.is_some());
        if eof {
            if open {
                self.out.push(LineSpan::new(self.line_start, self.end, 0));
            }
            return ScanState::default();
        }
        if open {
            ScanState::new(Some(self.line_start), self.carry_cr)
        } else {
            ScanState::default()
        }
    }
}
