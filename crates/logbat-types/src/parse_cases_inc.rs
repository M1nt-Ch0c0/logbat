use super::{ByteSpan, Level, ParseCase, ParsedLine, TimeOfDay};

pub fn push(out: &mut Vec<ParseCase>) {
    out.push(ParseCase {
        name: "canonical",
        base: 100,
        line: b"11-20 23:29:26.908  1376  3136 V Binder  : Caught",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+49),
            well_formed: true,
            time: Some(TimeOfDay { year: None, month: 11, day: 20, hour: 23, minute: 29, second: 26, frac: 908, frac_digits: 3 }),
            pid: Some(1376),
            tid: Some(3136),
            level: Some(Level::Verbose),
            tag: ByteSpan::new(100+33, 100+39),
            message: ByteSpan::new(100+43, 100+49),
        },
    });
    out.push(ParseCase {
        name: "year",
        base: 100,
        line: b"2024-11-20 23:29:26.908123  1376  3136 I ActivityManager: start",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+63),
            well_formed: true,
            time: Some(TimeOfDay { year: Some(2024), month: 11, day: 20, hour: 23, minute: 29, second: 26, frac: 908123, frac_digits: 6 }),
            pid: Some(1376),
            tid: Some(3136),
            level: Some(Level::Info),
            tag: ByteSpan::new(100+41, 100+56),
            message: ByteSpan::new(100+58, 100+63),
        },
    });
    out.push(ParseCase {
        name: "empty_tag",
        base: 100,
        line: b"11-20 23:29:26.908  1376  3136 E : message",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+42),
            well_formed: true,
            time: Some(TimeOfDay { year: None, month: 11, day: 20, hour: 23, minute: 29, second: 26, frac: 908, frac_digits: 3 }),
            pid: Some(1376),
            tid: Some(3136),
            level: Some(Level::Error),
            tag: ByteSpan::new(100+33, 100+33),
            message: ByteSpan::new(100+35, 100+42),
        },
    });
    out.push(ParseCase {
        name: "empty_msg",
        base: 100,
        line: b"11-20 23:29:26.908  1  2 D wm      :",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+36),
            well_formed: true,
            time: Some(TimeOfDay { year: None, month: 11, day: 20, hour: 23, minute: 29, second: 26, frac: 908, frac_digits: 3 }),
            pid: Some(1),
            tid: Some(2),
            level: Some(Level::Debug),
            tag: ByteSpan::new(100+27, 100+29),
            message: ByteSpan::new(100+36, 100+36),
        },
    });
    out.push(ParseCase {
        name: "frac6",
        base: 100,
        line: b"11-20 23:29:26.908123  1376  3136 D wm      : x",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+47),
            well_formed: true,
            time: Some(TimeOfDay { year: None, month: 11, day: 20, hour: 23, minute: 29, second: 26, frac: 908123, frac_digits: 6 }),
            pid: Some(1376),
            tid: Some(3136),
            level: Some(Level::Debug),
            tag: ByteSpan::new(100+36, 100+38),
            message: ByteSpan::new(100+46, 100+47),
        },
    });
    out.push(ParseCase {
        name: "frac9",
        base: 100,
        line: b"11-20 23:29:26.123456789  7  8 W A        : z",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+45),
            well_formed: true,
            time: Some(TimeOfDay { year: None, month: 11, day: 20, hour: 23, minute: 29, second: 26, frac: 123456789, frac_digits: 9 }),
            pid: Some(7),
            tid: Some(8),
            level: Some(Level::Warn),
            tag: ByteSpan::new(100+33, 100+34),
            message: ByteSpan::new(100+44, 100+45),
        },
    });
    out.push(ParseCase {
        name: "single_space",
        base: 100,
        line: b"11-20 23:29:26.908 1376 3136 V Binder  : Caught",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+47),
            well_formed: true,
            time: Some(TimeOfDay { year: None, month: 11, day: 20, hour: 23, minute: 29, second: 26, frac: 908, frac_digits: 3 }),
            pid: Some(1376),
            tid: Some(3136),
            level: Some(Level::Verbose),
            tag: ByteSpan::new(100+31, 100+37),
            message: ByteSpan::new(100+41, 100+47),
        },
    });
    out.push(ParseCase {
        name: "pid_pad",
        base: 100,
        line: b"11-20 23:29:26.908  0007  0008 I Foo_Bar : z",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+44),
            well_formed: true,
            time: Some(TimeOfDay { year: None, month: 11, day: 20, hour: 23, minute: 29, second: 26, frac: 908, frac_digits: 3 }),
            pid: Some(7),
            tid: Some(8),
            level: Some(Level::Info),
            tag: ByteSpan::new(100+33, 100+40),
            message: ByteSpan::new(100+43, 100+44),
        },
    });
    out.push(ParseCase {
        name: "silent",
        base: 100,
        line: b"11-20 23:29:26.908  1  2 S tag     : x",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+38),
            well_formed: true,
            time: Some(TimeOfDay { year: None, month: 11, day: 20, hour: 23, minute: 29, second: 26, frac: 908, frac_digits: 3 }),
            pid: Some(1),
            tid: Some(2),
            level: Some(Level::Silent),
            tag: ByteSpan::new(100+27, 100+30),
            message: ByteSpan::new(100+37, 100+38),
        },
    });
    out.push(ParseCase {
        name: "colon_msg",
        base: 100,
        line: b"11-20 23:29:26.908  1  2 I tag     : a:b",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+40),
            well_formed: true,
            time: Some(TimeOfDay { year: None, month: 11, day: 20, hour: 23, minute: 29, second: 26, frac: 908, frac_digits: 3 }),
            pid: Some(1),
            tid: Some(2),
            level: Some(Level::Info),
            tag: ByteSpan::new(100+27, 100+30),
            message: ByteSpan::new(100+37, 100+40),
        },
    });
    out.push(ParseCase {
        name: "feb31",
        base: 100,
        line: b"02-31 00:00:00.000  1  2 I tag     : x",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+38),
            well_formed: true,
            time: Some(TimeOfDay { year: None, month: 2, day: 31, hour: 0, minute: 0, second: 0, frac: 0, frac_digits: 3 }),
            pid: Some(1),
            tid: Some(2),
            level: Some(Level::Info),
            tag: ByteSpan::new(100+27, 100+30),
            message: ByteSpan::new(100+37, 100+38),
        },
    });
    out.push(ParseCase {
        name: "utf8_msg",
        base: 100,
        line: b"11-20 23:29:26.908  1  2 I tag     : \xe4\xbd\xa0\xe5\xa5\xbd",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+43),
            well_formed: true,
            time: Some(TimeOfDay { year: None, month: 11, day: 20, hour: 23, minute: 29, second: 26, frac: 908, frac_digits: 3 }),
            pid: Some(1),
            tid: Some(2),
            level: Some(Level::Info),
            tag: ByteSpan::new(100+27, 100+30),
            message: ByteSpan::new(100+37, 100+43),
        },
    });
    out.push(ParseCase {
        name: "inner_space_tag",
        base: 100,
        line: b"11-20 23:29:26.908  1  2 I Test2 test  : msg",
        expect: ParsedLine {
            content: ByteSpan::new(100, 100+44),
            well_formed: true,
            time: Some(TimeOfDay { year: None, month: 11, day: 20, hour: 23, minute: 29, second: 26, frac: 908, frac_digits: 3 }),
            pid: Some(1),
            tid: Some(2),
            level: Some(Level::Info),
            tag: ByteSpan::new(100+27, 100+37),
            message: ByteSpan::new(100+41, 100+44),
        },
    });
    out.push(ParseCase {
        name: "bad_text",
        base: 100,
        line: b"not a threadtime line",
        expect: ParsedLine::raw(100, 100+21),
    });
    out.push(ParseCase {
        name: "bad_month",
        base: 100,
        line: b"13-20 23:29:26.908  1376  3136 D wm      : x",
        expect: ParsedLine::raw(100, 100+44),
    });
    out.push(ParseCase {
        name: "bad_pid",
        base: 100,
        line: b"11-20 23:29:26.908  4294967296  1 I tag     : x",
        expect: ParsedLine::raw(100, 100+47),
    });
    out.push(ParseCase {
        name: "bad_level",
        base: 100,
        line: b"11-20 23:29:26.908  1  2 i tag     : x",
        expect: ParsedLine::raw(100, 100+38),
    });
    out.push(ParseCase {
        name: "bad_tab",
        base: 100,
        line: b"11-20 23:29:26.908\x091  2 I tag     : x",
        expect: ParsedLine::raw(100, 100+37),
    });
    out.push(ParseCase {
        name: "bad_nocolon",
        base: 100,
        line: b"11-20 23:29:26.908  1  2 I tag",
        expect: ParsedLine::raw(100, 100+30),
    });
    out.push(ParseCase {
        name: "bad_sec",
        base: 100,
        line: b"11-20 23:29:60.908  1  2 I tag     : x",
        expect: ParsedLine::raw(100, 100+38),
    });
    out.push(ParseCase {
        name: "bad_day",
        base: 100,
        line: b"11-00 23:29:26.908  1  2 I tag     : x",
        expect: ParsedLine::raw(100, 100+38),
    });
    out.push(ParseCase {
        name: "bad_nospace_level",
        base: 100,
        line: b"11-20 23:29:26.908  1  2 I:tag: x",
        expect: ParsedLine::raw(100, 100+33),
    });
    out.push(ParseCase {
        name: "bad_frac10",
        base: 100,
        line: b"11-20 23:29:26.1234567890  1  2 I tag     : x",
        expect: ParsedLine::raw(100, 100+45),
    });
}
