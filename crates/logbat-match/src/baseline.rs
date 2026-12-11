//! 朴素双层循环。每个起点都试，失配就停，允许重叠。

use logbat_types::{ByteOffset, ByteSpan, Error};

use crate::util::{check_input, byte_eq, push_hit};

pub fn find_baseline(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    check_input(base, hay, needle)?;
    let n = needle.len();
    if hay.len() < n {
        return Ok(());
    }
    let last = hay.len() - n;
    for i in 0..=last {
        let mut matched = true;
        for j in 0..n {
            if !byte_eq(hay[i + j], needle[j], ascii_case_fold) {
                matched = false;
                break;
            }
        }
        if matched {
            push_hit(out, base, i, n);
        }
    }
    Ok(())
}
