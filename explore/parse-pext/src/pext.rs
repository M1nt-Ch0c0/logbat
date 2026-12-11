//! BMI2 `pext` 把定宽日期时间的数字低四位压出来。
//! intrinsic 和 `asm!` 各一份单态副本。`asm!` 只用 caller-saved：rax rcx rdx。

use logbat_types::{ByteOffset, ParsedLine, TimeOfDay};

use crate::scalar::parse_baseline;
use crate::tail::{finish, load_u16, load_u32, load_u64, parse_frac, ranges_ok, raw_at};
use crate::wide::{
    bcd2_at, bcd4, bcd_pairs, classify, digits_ok, seps_are, two_ascii_digits, Prefix, DIGIT_EXCEPT_2_5,
    DIGIT_YEAR, PEXT_PAIRS, PEXT_SS, PEXT_YEAR, SEP_2_5, SEP_COLON_COLON, SEP_SPACE_COLON, SS_EXPECT,
    SS_MASK,
};

#[inline(always)]
fn noyear(line: &[u8], w0: u64, w1: u64, p0: u64, p1: u64) -> Option<(TimeOfDay, usize)> {
    if line[14] != b'.' {
        return None;
    }
    if !seps_are(w1, SEP_2_5, SEP_COLON_COLON) {
        return None;
    }
    if !digits_ok(w0, DIGIT_EXCEPT_2_5) || !digits_ok(w1, DIGIT_EXCEPT_2_5) {
        return None;
    }
    let (month, day, hour_a) = bcd_pairs(p0);
    let (hour, minute, second) = bcd_pairs(p1);
    if hour != hour_a || !ranges_ok(month, day, hour, minute, second) {
        return None;
    }
    let (frac, frac_digits, i) = parse_frac(line, 15)?;
    Some((
        TimeOfDay {
            year: None,
            month,
            day,
            hour,
            minute,
            second,
            frac,
            frac_digits,
        },
        i,
    ))
}

#[inline(always)]
fn year(line: &[u8], wy: u64, wd: u64, wss: u32, py: u64, pd: u64, ps: u64) -> Option<(TimeOfDay, usize)> {
    if !seps_are(wd, SEP_2_5, SEP_SPACE_COLON) {
        return None;
    }
    if wss & SS_MASK != SS_EXPECT || !two_ascii_digits(load_u16(line, 17)) {
        return None;
    }
    if !digits_ok(wy, DIGIT_YEAR) || !digits_ok(wd, DIGIT_EXCEPT_2_5) {
        return None;
    }
    let year_n = bcd4(py);
    let month = bcd2_at(py, 16);
    let (day, hour, minute) = bcd_pairs(pd);
    let second = bcd2_at(ps, 0);
    if !ranges_ok(month, day, hour, minute, second) {
        return None;
    }
    let (frac, frac_digits, i) = parse_frac(line, 20)?;
    Some((
        TimeOfDay {
            year: Some(year_n),
            month,
            day,
            hour,
            minute,
            second,
            frac,
            frac_digits,
        },
        i,
    ))
}

macro_rules! define_pext {
    ($name:ident, $op:ident) => {
        /// # Safety
        /// 调用前必须确认当前 CPU 支持 BMI2。
        #[cfg(target_arch = "x86_64")]
        #[target_feature(enable = "bmi2")]
        #[inline]
        pub unsafe fn $name(base: ByteOffset, line: &[u8]) -> ParsedLine {
            let parsed = match classify(line) {
                Some(Prefix::NoYear(w0)) => {
                    let w1 = load_u64(line, 6);
                    let p0 = $op(w0, PEXT_PAIRS);
                    let p1 = $op(w1, PEXT_PAIRS);
                    noyear(line, w0, w1, p0, p1)
                }
                Some(Prefix::Year(wy)) => {
                    if line.len() < 21 {
                        None
                    } else {
                        let wd = load_u64(line, 8);
                        let wss = load_u32(line, 16);
                        let py = $op(wy, PEXT_YEAR);
                        let pd = $op(wd, PEXT_PAIRS);
                        let ps = $op(wss as u64, PEXT_SS);
                        year(line, wy, wd, wss, py, pd, ps)
                    }
                }
                None => None,
            };
            match parsed {
                Some((time, i)) => finish(base, line, i, time),
                None => raw_at(base, base + line.len() as u64),
            }
        }
    };
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "bmi2")]
#[inline]
unsafe fn pext_i(val: u64, mask: u64) -> u64 {
    core::arch::x86_64::_pext_u64(val, mask)
}

/// `pext rax, rcx, rdx`。模板里只出现 caller-saved 的 rax/rcx/rdx。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "bmi2")]
#[inline]
unsafe fn pext_a(val: u64, mask: u64) -> u64 {
    let dst: u64;
    unsafe {
        core::arch::asm!(
            "pext rax, rcx, rdx",
            in("rcx") val,
            in("rdx") mask,
            out("rax") dst,
            options(pure, nomem, nostack),
        );
    }
    dst
}

define_pext!(parse_pext_hot, pext_i);
define_pext!(parse_pext_asm_hot, pext_a);

#[cfg(target_arch = "x86_64")]
fn bmi2() -> bool {
    std::is_x86_feature_detected!("bmi2")
}

#[inline(never)]
pub fn parse_pext(base: ByteOffset, line: &[u8]) -> ParsedLine {
    #[cfg(target_arch = "x86_64")]
    if bmi2() {
        return unsafe { parse_pext_hot(base, line) };
    }
    parse_baseline(base, line)
}

#[inline(never)]
pub fn parse_pext_asm(base: ByteOffset, line: &[u8]) -> ParsedLine {
    #[cfg(target_arch = "x86_64")]
    if bmi2() {
        return unsafe { parse_pext_asm_hot(base, line) };
    }
    parse_baseline(base, line)
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use crate::wide::{bcd2_at, bcd4, bcd_pairs, PEXT_PAIRS, PEXT_YEAR};

    #[test]
    fn pext_pairs_match_known_word() {
        if !std::is_x86_feature_detected!("bmi2") {
            return;
        }
        unsafe {
            let w = u64::from_le_bytes(*b"11-20 23");
            assert_eq!(bcd_pairs(pext_i(w, PEXT_PAIRS)), (11, 20, 23));
            assert_eq!(pext_a(w, PEXT_PAIRS), pext_i(w, PEXT_PAIRS));
            let w = u64::from_le_bytes(*b"23:29:26");
            assert_eq!(bcd_pairs(pext_i(w, PEXT_PAIRS)), (23, 29, 26));
            let w = u64::from_le_bytes(*b"2024-11-");
            let p = pext_i(w, PEXT_YEAR);
            assert_eq!(bcd4(p), 2024);
            assert_eq!(bcd2_at(p, 16), 11);
            assert_eq!(pext_a(w, PEXT_YEAR), p);
            let ss = u32::from_le_bytes(*b":26.") as u64;
            assert_eq!(bcd2_at(pext_i(ss, PEXT_SS), 0), 26);
            assert_eq!(pext_a(ss, PEXT_SS), pext_i(ss, PEXT_SS));
        }
    }
}
