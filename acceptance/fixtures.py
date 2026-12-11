"""为验收生成固定文件、带序号的日志流，并核验采集文件的完整性。"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

REPO = Path(__file__).resolve().parents[1]
UPSTREAM_SHA = "3aabd7ce89c53736e21c7ebe7df2e90fe694a6089344bc95fca0385a384fe0f5"
LARGE_SHA = "1b57a634ba462feca412412bf87a343c4b6c2df3b4f9e83a2d211ebdcd56871e"


def prepare(args):
    evidence = json.loads((REPO / "review/lognote-parity-results.json").read_text(encoding="utf-8"))
    fixture = evidence["fixture"]
    six = ("\n".join(fixture["case_lines"]) + "\n").encode()
    if hashlib.sha256(six).hexdigest() != fixture["case_log_sha256"]:
        raise ValueError("六行样本的哈希与实测记录不一致")
    files = {
        "six.log": six,
        "append.log": fixture["append_text"].encode(),
        "bare-cr.log": fixture["bare_cr_text"].encode(),
        "empty.log": b"",
        "mixed.bin": b"a\r\n\r\nb\n\xc3(\x00\nend",
        "tags.log": (
            "12-05 22:22:48.538  728 1160 I zygote  : first\n"
            "12-05 22:23:37.314 1436 1753 D PackageManager: second\n"
            "05-19 11:18:43.466 0 0 I Team Tag]} : spaced tag\n"
            "05-19 11:18:43.467 0 0 I  : empty tag\n"
        ).encode(),
        "studio.log": b"2024-12-24 11:47:05.005  1351-2455  Test0  TestPackage  W  keep  spaces\n",
        "time.log": b"11-20 23:29:26.908  W/Test0(  1376): keep  spaces\n",
        "custom.log": b"101;NOTICE;first\n102;ALERT;second\n",
    }
    # 第一行正文恰为 1 MiB，随后是短行。UTF-8 多字节字符跨选区时有明确期望。
    head = b"BEGIN|" + b"x" * (512 * 1024)
    middle = "|中🙂e\u0301|MID|".encode()
    end = b"|END"
    files["long.log"] = head + middle + b"y" * (2**20 - len(head + middle + end)) + end + b"\nafter\n"
    if args.sample:
        official = args.sample.read_bytes()
        if hashlib.sha256(official).hexdigest() != UPSTREAM_SHA:
            raise ValueError("上游 test_log.txt 的字节与 1.2 样本不同")
        files["upstream.log"] = official
    args.directory.mkdir(parents=True, exist_ok=True)
    if any(args.directory.iterdir()):
        raise ValueError("请选择新的或空的输出目录，以免覆盖验收证据")
    for name, data in files.items():
        (args.directory / name).write_bytes(data)
    if args.large:
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run([sys.executable, str(REPO / "review/depth/corpus.py")], cwd=tmp, check=True)
            corpus = Path(tmp, "corpus.log")
            for name, copies in (("400k.log", 4), ("1m.log", 10)):
                digest = hashlib.sha256()
                with (args.directory / name).open("wb") as output:
                    for _ in range(copies):
                        with corpus.open("rb") as source:
                            while chunk := source.read(1024 * 1024):
                                output.write(chunk)
                                digest.update(chunk)
                if copies == 4 and digest.hexdigest() != LARGE_SHA:
                    raise ValueError("40 万行输入与此前配对基准不同")
                print(name, digest.hexdigest())
    print(f"已准备样本目录 {args.directory}")


def record(sequence):
    return f"01-02 10:00:00.000  101  11 I Stream  : seq={sequence:08d}\n".encode("ascii")


def stream(args):
    begin = time.monotonic()
    # 每批至多覆盖 20 ms 的输入时间。rate=0 用于快速离线复现。
    batch = max(1, args.rate // 50) if args.rate else 1000
    for base in range(0, args.rows, batch):
        stop = min(base + batch, args.rows)
        if args.rate:
            time.sleep(max(0, begin + base / args.rate - time.monotonic()))
        for index in range(base, stop):
            sys.stdout.buffer.write(record(args.start + index))
        sys.stdout.buffer.flush()


def check_stream(args):
    seen = 0
    for path in args.files:
        with path.open("rb") as source:
            for local_line, line in enumerate(source, 1):
                if line.endswith(b"\r\n"):
                    line = line[:-2] + b"\n"
                expected = args.start + seen
                if seen >= args.rows or line != record(expected):
                    raise ValueError(f"{path} 第 {local_line} 行与输入不符，期望序号 {expected}")
                seen += 1
    if seen != args.rows:
        raise ValueError(f"期望 {args.rows} 行，实际 {seen} 行")
    print(f"已核对 {seen} 行，起始序号 {args.start}")


def nonnegative(value):
    number = int(value)
    if number < 0:
        raise argparse.ArgumentTypeError("数值应为非负整数")
    return number


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subs = parser.add_subparsers(dest="command", required=True)
    make = subs.add_parser("prepare", help="生成验收文件")
    make.add_argument("directory", type=Path)
    make.add_argument("--sample", type=Path, help="固定版本 LogNote 的 test_log.txt")
    make.add_argument("--large", action="store_true", help="另生成 40 万和 100 万行")
    make.set_defaults(action=prepare)
    feed = subs.add_parser("stream", help="向标准输出写入从指定序号开始的 threadtime 日志")
    feed.add_argument("--rate", type=nonnegative, default=0, help="每秒行数，0 表示尽快")
    feed.set_defaults(action=stream)
    check = subs.add_parser("check-stream", help="按提供的文件顺序核对完整日志流")
    check.add_argument("files", nargs="+", type=Path)
    check.set_defaults(action=check_stream)
    for sub in (feed, check):
        sub.add_argument("--rows", type=nonnegative, required=True)
        sub.add_argument("--start", type=nonnegative, default=0)
    args = parser.parse_args()
    try:
        args.action(args)
    except (OSError, ValueError) as exc:
        parser.exit(1, f"{exc}\n")


if __name__ == "__main__":
    main()
