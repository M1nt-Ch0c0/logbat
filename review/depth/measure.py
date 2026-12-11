import csv
import os
import re
import subprocess
from pathlib import Path

folder = Path.cwd()
def measure(args):
    return subprocess.run(["taskset", "-c", os.environ.get("BENCH_CPU", "0"), *args],
                          stdout=subprocess.PIPE, check=True, text=True).stdout

with open("split.csv", "w") as out:
    w = csv.writer(out)
    w.writerow(("round", "engine", "pass", "ns", "field_length_sum", "digest"))
    for r, order in enumerate(["note base fast", "fast base note", "base note fast", "fast note base"]):
        for name in order.split():
            args = (["java", "-Djava.awt.headless=true", "-Duser.home="+str(folder/"jvmhome"),
                     "-Xms256m", "-Xmx768m", "-cp", "LogNote.jar", "SplitBench.java"]
                    if name == "note" else ["./"+name+"-split"])
            data = measure([*args, "corpus.log"])
            assert "verify 18140264357804000869" in data
            samples = re.findall(r"^(\d+) (\d+) (5291444)$", data, re.M)
            assert len(samples) == 9
            for i, ns, total in samples:
                w.writerow((r, name, i, ns, total, "18140264357804000869"))
            out.flush()
with open("e2e.csv", "w") as out:
    w = csv.writer(out)
    for r, order in enumerate(["base fast compact", "compact fast base", "fast base compact", "compact base fast"]):
        for name in order.split():
            data = list(csv.reader(measure(["./"+name+"-e2e"]).splitlines()))
            if r == 0 and name == "base":
                w.writerow(["round", "variant", *data[0]])
            assert len(data) == 9
            for row in data[1:]:
                assert row[3:6] == ["6086463", "100800", "9980"], row
                w.writerow([r, name, *row])
            out.flush()
Path("tail.csv").write_text("line_bytes,chunk_bytes,repeat,ns\n"+measure(["./tail-cost"]))
