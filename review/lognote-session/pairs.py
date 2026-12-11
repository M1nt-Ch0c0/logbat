"""Run from a private X display. The Java classes and Rust executable are built first."""
import argparse
import csv
import hashlib
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

SEED = 0xCBF29CE484222325
PRIME = 1099511628211
MASK = (1 << 64) - 1
SEPARATOR = re.compile(rb"\s+:\s+|:?\s+", re.ASCII)
COLS = "rows kept first_ns open_ns filter_ns page_p50_ns page_p95_ns row_hash page_hash first_hash".split()


def oracle(path):
    data = path.read_bytes()
    lines = data.split(b"\n")
    if lines[-1] == b"":
        lines.pop()
    lines = [line.removesuffix(b"\r") for line in lines]

    def cells(i):
        fields = SEPARATOR.split(lines[i], maxsplit=6)
        return fields if len(fields) == 7 else [b""] * 6 + [lines[i]]

    def digest(h, i):
        h = ((h ^ i) * PRIME) & MASK
        for field in cells(i):
            for b in field:
                h = ((h ^ b) * PRIME) & MASK
            h = ((h ^ 256) * PRIME) & MASK
        return h

    kept = [i for i in range(len(lines)) if cells(i)[4] not in (b"V", b"D")]
    row_hash = first_hash = page_hash = SEED
    for i in kept:
        row_hash = ((row_hash ^ i) * PRIME) & MASK
    for i in range(min(200, len(lines))):
        first_hash = digest(first_hash, i)
    state = 1
    for _ in range(100):
        state = (state * 6364136223846793005 + 1) & MASK
        start = state % len(kept)
        for i in kept[start:start + 20]:
            page_hash = digest(page_hash, i)
    return len(lines), len(kept), (row_hash, page_hash, first_hash), hashlib.sha256(data).hexdigest()


def main():
    p = argparse.ArgumentParser()
    for arg in ("jar", "classes", "session", "android", "large", "output"):
        p.add_argument("--" + arg, required=True, type=Path)
    p.add_argument("--java", default="java")
    args = p.parse_args()
    java = shutil.which(args.java)
    inputs = [(name, path.resolve(), budget) for name, path, budget in
              [("android", args.android, 16), ("large", args.large, 6)]]
    rust = str(args.session.resolve())
    classes = str(args.classes.resolve())
    with tempfile.TemporaryDirectory(prefix="lognote-model-") as tmp, args.output.open("w") as out:
        work = Path(tmp)
        jar = work / "LogNote.jar"
        shutil.copyfile(args.jar, jar)
        if hashlib.sha256(jar.read_bytes()).hexdigest() != "35f6ef054ef4e3b2546c8a01deb0dc81e31b0e7f77cf5ab4280758e9078bc4ff":
            raise ValueError("expected the LogNote 1.2 issue-26 release JAR")
        empty = work / "empty.log"
        empty.touch()
        small = work / "small.log"
        small.write_bytes(b"".join(args.android.read_bytes().splitlines(keepends=True)[:40]))
        inputs.insert(0, ("small", small, 16))
        (work / "lognote.xml").write_text(
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            '<!DOCTYPE properties SYSTEM "http://java.sun.com/dtd/properties.dtd">\n'
            '<properties><entry key="CONFIG_VERSION">4</entry>'
            '<entry key="VIEW_COLUMN_MODE">true</entry><entry key="LOG_LEVEL">1</entry></properties>\n')
        writer = csv.writer(out, lineterminator="\n")
        writer.writerow(["input", "sha256", "round", "delay_ms", "engine", *COLS, "prefix_ns"])
        for case, (name, path, budget) in enumerate(inputs):
            total, kept, digests, sha = oracle(path)
            for run, delay in enumerate((0, 25, 50, 75, 90)):
                common = [str(path), str(total), str(kept), str(delay)]
                tasks = [
                    ("lognote", [java, "-Xms96m", "-Xmx1536m", "-Duser.home=" + tmp,
                                 "-cp", str(jar) + ":" + classes, "ModelBench", *common, str(empty)]),
                    ("logbat", [rust, *common, str(budget)]),
                ]
                if (case + run) % 2:
                    tasks.reverse()
                for engine, cmd in tasks:
                    result = subprocess.run(cmd, cwd=tmp, capture_output=True, text=True, timeout=120)
                    if result.returncode:
                        raise RuntimeError(result.stdout[-1200:] + result.stderr[-1800:])
                    rows = [line.split()[1:] for line in result.stdout.splitlines() if line.startswith("RESULT ")]
                    if len(rows) != 1:
                        raise ValueError(f"{name}/{engine}: missing or duplicate RESULT")
                    values = list(map(int, rows[0]))
                    if (len(values) != len(COLS) or values[:2] != [total, kept]
                            or tuple(values[-3:]) != digests):
                        raise ValueError(f"{name}/{engine}: results disagree with the reference: {values}")
                    prefix = ""
                    if engine == "logbat":
                        prefix, = (int(line.split()[1]) for line in result.stdout.splitlines()
                                   if line.startswith("PREFIX "))
                        if not 0 < prefix <= values[2]:
                            raise ValueError("invalid prefix or first display page timing")
                    writer.writerow([name, sha, run + 1, delay, engine, *values, prefix])
                    out.flush()
                print(f"{name} pair {run + 1}/5 verified", flush=True)


if __name__ == "__main__":
    main()
