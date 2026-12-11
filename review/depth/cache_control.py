import csv
import os
import re
import subprocess
from pathlib import Path

with open("cache.csv", "w") as out:
    w = csv.writer(out)
    w.writerow(("round", "engine", "pass", "ns", "field_length_sum", "digest"))
    for r, order in enumerate(["note cached", "cached note"] * 2):
        for engine in order.split():
            harness = "SplitBench.java" if engine == "note" else "CachedBench.java"
            cmd = ["taskset", "-c", os.environ.get("BENCH_CPU", "0"), "java", "-Djava.awt.headless=true",
                   "-Duser.home="+str(Path.cwd()/"jvmhome"), "-Xms256m", "-Xmx768m", "-cp",
                   "LogNote.jar", harness, "corpus.log"]
            data = subprocess.check_output(cmd, text=True)
            assert "verify 18140264357804000869" in data
            samples = re.findall(r"^(\d+) (\d+) (5291444)$", data, re.M)
            assert len(samples) == 9
            for i, ns, total in samples:
                w.writerow((r, engine, i, ns, total, "18140264357804000869"))
            out.flush()
