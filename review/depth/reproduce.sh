#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
work=$(mktemp -d)
echo "Benchmark directory: $work"
mkdir -p "$work/src" "$work/jvmhome"
cd "$repo"
git ls-files -co --exclude-standard -z -- 'Cargo.toml' 'Cargo.lock' '*/Cargo.toml' '*.rs' |
    tar --null -T - -cf - | tar -xf - -C "$work/src"
cd "$work"
cp "$here"/{SplitBench.java,CachedBench.java,measure.py,cache_control.py} .
python3 "$here/corpus.py"
echo '48270702c63dc769c8c9350a7ac7fb58686f3dad3cb68b45a0889dbce6a7f8c9  corpus.log' | sha256sum -c -
curl -fL -o upstream.zip https://github.com/cdcsgit/lognote/releases/download/1.2/LogNote-1.2-fix_issue_26.zip
echo '6e724fff87767b4f613aea6fca7757fdd85e5503799352474457ca5ecbff7d98  upstream.zip' | sha256sum -c -
unzip -p upstream.zip 'LogNote-1.2-fix_26/LogNote.jar' >LogNote.jar
echo '35f6ef054ef4e3b2546c8a01deb0dc81e31b0e7f77cf5ab4280758e9078bc4ff  LogNote.jar' | sha256sum -c -
cd src
export CARGO_TARGET_DIR="$work/build"
bins="$CARGO_TARGET_DIR/release"
cp "$here/split-compare.rs" crates/logbat-field-store/src/bin/
build() {
    cargo build --locked --release -j 3 -p logbat-field-store --bins
}
# The shipping formatter includes the threadtime optimization. Build the
# historical regex baseline in this private copy, then restore the fast path.
format=crates/logbat-format/src/lib.rs
cp "$format" ../fast-format.rs
python3 - "$format" <<'PY'
from pathlib import Path
import sys

path = Path(sys.argv[1])
source = path.read_text()
guard = "if let Some(columns) = self.threadtime_columns {"
if source.count(guard) != 1:
    raise SystemExit("threadtime dispatch changed; check the baseline benchmark")
path.write_text(source.replace(guard, "if let Some(columns) = None::<usize> {"))
PY
build
cp "$bins/field-store-race" ../base-e2e
cp "$bins/split-compare" ../base-split
cp ../fast-format.rs "$format"
cp "$here/tail-cost.rs" crates/logbat-field-store/src/bin/
build
cp "$bins/field-store-race" ../fast-e2e
cp "$bins/split-compare" ../fast-split
cp "$bins/tail-cost" ../tail-cost
patch -p1 < "$here/compact.patch"
build
cp "$bins/field-store-race" ../compact-e2e
cargo test --locked -p logbat-format -p logbat-field-store
cd "$work"
python3 measure.py
python3 cache_control.py
echo "Results: $work/{split,e2e,tail,cache}.csv"
