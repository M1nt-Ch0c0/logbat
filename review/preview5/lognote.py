"""Replay the shared model benchmark on both acceptance fixtures, one engine per run."""
import argparse
import csv
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

BENCH = Path(__file__).resolve().parents[1] / "lognote-session"
sys.path.insert(0, str(BENCH))
from pairs import COLS, oracle

JAR_HASH = "35f6ef054ef4e3b2546c8a01deb0dc81e31b0e7f77cf5ab4280758e9078bc4ff"


def prepare_java(work, source):
    jar = work / "LogNote.jar"
    shutil.copyfile(source, jar)
    if hashlib.sha256(jar.read_bytes()).hexdigest() != JAR_HASH:
        raise ValueError("expected LogNote 1.2 issue-26 release JAR")
    (work / "lognote.xml").write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!DOCTYPE properties SYSTEM "http://java.sun.com/dtd/properties.dtd">\n'
        '<properties><entry key="CONFIG_VERSION">4</entry>'
        '<entry key="VIEW_COLUMN_MODE">true</entry><entry key="LOG_LEVEL">1</entry></properties>\n')
    subprocess.run(["javac", "-cp", jar, "-d", work, BENCH / "ModelBench.java"], check=True)
    return ["java", "-Xms96m", "-Xmx1536m", "-Duser.home=" + str(work),
            "-cp", os.pathsep.join([str(jar), str(work)]), "ModelBench"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    engine = parser.add_mutually_exclusive_group(required=True)
    engine.add_argument("--jar", type=Path, help="LogNote 1.2 JAR")
    engine.add_argument("--session", type=Path, help="compiled review/lognote-session/session.rs")
    parser.add_argument("--budget", type=int, default=256, help="Rust limits.memory in MiB")
    parser.add_argument("--fixtures", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp, args.output.open("w") as out:
        work = Path(tmp)
        empty = work / "empty.log"
        empty.touch()
        runner = prepare_java(work, args.jar) if args.jar else [args.session.resolve()]
        writer = csv.writer(out, lineterminator="\n")
        writer.writerow(["input", "sha256", "round", "delay_ms", "engine", *COLS, "prefix_ns"])
        for name in ("400k", "1m"):
            path = (args.fixtures / (name + ".log")).resolve()
            total, kept, digests, sha = oracle(path)
            for index, delay in enumerate((0, 25, 50, 75, 90), start=1):
                cmd = [*runner, path, str(total), str(kept), str(delay), empty if args.jar else str(args.budget)]
                run = subprocess.run(cmd, cwd=work, capture_output=True, text=True, timeout=180)
                if run.returncode:
                    raise RuntimeError(run.stdout[-1200:] + run.stderr[-1800:])
                values, = [list(map(int, line.split()[1:])) for line in run.stdout.splitlines()
                           if line.startswith("RESULT ")]
                if len(values) != len(COLS) or values[:2] != [total, kept] or tuple(values[-3:]) != digests:
                    raise ValueError(f"oracle mismatch at {name} round {index}: {values}")
                prefix = ""
                if args.session:
                    prefix, = [int(line.split()[1]) for line in run.stdout.splitlines() if line.startswith("PREFIX ")]
                    if not 0 < prefix <= values[2]:
                        raise ValueError("invalid prefix or first page timing")
                writer.writerow([name, sha, index, delay, "lognote" if args.jar else "logbat", *values, prefix])
                out.flush()
                print(f"{name} round {index}/5 verified", flush=True)


if __name__ == "__main__":
    main()
