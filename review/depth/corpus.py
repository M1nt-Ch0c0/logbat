from pathlib import Path

with Path("corpus.log").open("w", encoding="ascii", newline="\n") as output:
    for i in range(100_000):
        level = "VDIWEF"[i % 6]
        line = (f"11-20 23:29:26.{i % 1000:03d}  {i % 50000 + 1000}  "
                f"{i % 4000 + 1000} {level} Tag{i}  : message  {i}")
        if i % 19 == 0:
            line = f"raw line: {i}"
        if i % 97 == 0:
            line = ""
        print(line, file=output)
