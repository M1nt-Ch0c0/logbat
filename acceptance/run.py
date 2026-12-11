"""Run Linux model-level acceptance and write observations for every scenario ID."""
import argparse
from collections import Counter
import csv
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import time
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
HERE = ROOT / 'acceptance'
JAR_SHA = "35f6ef054ef4e3b2546c8a01deb0dc81e31b0e7f77cf5ab4280758e9078bc4ff"


def run(args, *, cwd=ROOT, env=None, timeout=300):
    p = subprocess.run(args, cwd=cwd, env=env, stdout=subprocess.PIPE,
                       stderr=subprocess.STDOUT, encoding="utf-8", errors="replace", timeout=timeout)
    if p.returncode:
        raise RuntimeError(f"{args[0]} returned {p.returncode}\n{p.stdout[-5000:]}")
    return p.stdout


def sha(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def probe_model(data, work):
    build = run(["cargo", "build", "--release", "--locked", "-p", "logbat-session", "--lib", "--message-format=json"])
    rlib = next(Path(f) for line in build.splitlines() if line.startswith('{')
                for f in json.loads(line).get('filenames', [])
                if Path(f).name == "liblogbat_session.rlib")
    exe = work / "probe"
    run(["rustc", "--edition=2021", "-C", "opt-level=3", "-C", "lto=thin", "-C", "codegen-units=1", HERE / "model_probe.rs", "-L",
         f"dependency={rlib.parent / 'deps'}", "--extern", f"logbat_session={rlib}", "-o", exe])
    return dict(line.split('\t', 1) for line in run([exe, data]).splitlines())


def reference(args, work, data):
    if not args.jar:
        return {}
    jar = args.jar.resolve()
    if sha(jar) != JAR_SHA:
        raise ValueError("LogNote JAR checksum differs from reference.json")
    run([args.java, "-m", "jdk.compiler/com.sun.tools.javac.Main", "-cp", jar,
         "-d", work, ROOT / "review/lognote-session/ModelBench.java", HERE / "ReferenceRows.java"])
    home = work / 'lognote-home'
    home.mkdir()
    (home/'lognote.xml').write_text('<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!DOCTYPE properties SYSTEM "http://java.sun.com/dtd/properties.dtd">\n'
        '<properties><entry key="CONFIG_VERSION">4</entry><entry key="VIEW_COLUMN_MODE">true</entry>'
        '<entry key="LOG_LEVEL">1</entry></properties>\n')
    out = run([args.java, "-Xmx512m", f"-Duser.home={home}", "-cp", f"{work}{os.pathsep}{jar}",
               "ReferenceRows", data], cwd=home, env={**os.environ, "LOGNOTE_HOME": str(home)})
    return dict(line[4:].split('\t', 1) for line in out.splitlines() if line.startswith('OBS\t'))


# Names refer to assertions in logbat-session. Partial means the test covers only substeps.
TESTS = {
    'API-01': ('partial', 'isolated_prefix_cancel_stale_and_fixed_endpoint', 'file_transactions_pages_and_display_coordinates'),
    'API-02': ('partial', 'isolated_prefix_cancel_stale_and_fixed_endpoint'),
    'API-03': ('partial', 'isolated_prefix_cancel_stale_and_fixed_endpoint', 'file_transactions_pages_and_display_coordinates'),
    'API-04': ('pass','shared_v1_fixture_for_memory_and_disk'),
    'API-05': ('partial','rolling_evicted_tail_retry_and_stable_ack','shared_v1_fixture_for_memory_and_disk'),
    'API-06': ('partial','live_query_rebuilds_preserve_concurrent_tail_updates_and_requests'),
    'API-07': ('partial','source_tables_and_view_round_trip','rolling_evicted_tail_retry_and_stable_ack'),
    'API-08': ('partial','file_transactions_pages_and_display_coordinates'),
    'API-09': ('partial','file_backpressure_retains_unacknowledged_data_across_stop'),
    'API-10': ('partial','cancelled_export_preserves_destination_and_replacement_preserves_export'),
    'API-11': ('partial','synchronous_compatibility_and_independent_oracle'),
    'STORE-01': ('partial','shared_v1_fixture_for_memory_and_disk'),
    'STORE-02': ('partial','quota_retry_disk_and_snapshot_reclamation','automatic_spill_moves_shared_pages_and_keeps_the_last_valid_limit'),
    'STORE-03': ('pass','rolling_evicted_tail_retry_and_stable_ack'),
    'STORE-04': ('partial','slow_export_reads_one_version_while_the_writer_rotates_and_releases_pages',
                 'cancelled_export_preserves_destination_and_replacement_preserves_export'),
    'STORE-05': ('partial','whole_lines_over_parse_limit_can_still_be_exported_and_retried'),
    'STORE-06': ('partial','wide_line_through_the_public_file_and_export_interfaces'),
    'ARC-01': ('partial','shared_v1_fixture_for_memory_and_disk'),
    'ARC-02': ('partial','broken_archives_and_quota_do_not_replace_the_current_session'),
    'ARC-03': ('partial','cross_process_commit_read_locks_and_crash_recovery','broken_archives_and_quota_do_not_replace_the_current_session'),
    'ARC-04': ('partial','cross_process_commit_read_locks_and_crash_recovery'),
    'ARC-05': ('partial','two_publishers_compare_the_same_starting_manifest'),
    'ARC-06': ('partial','source_tables_and_view_round_trip'),
    'ADB-01': ('partial','adb_adapter_preserves_serial_arguments_and_exit_status'),
    'ADB-05': ('partial','adb_adapter_preserves_serial_arguments_and_exit_status'),
    'LIVE-01': ('partial','follow_rotation_and_subprocess_stop'),
    'LIVE-02': ('partial','follow_rotation_and_subprocess_stop'),
    'LIVE-05': ('partial','follow_rotation_and_subprocess_stop'),
    'TRG-06': ('partial','invalid_trigger_does_not_suppress_other_rules_or_replay_history','shared_v1_fixture_for_memory_and_disk'),
    'TRG-07': ('partial','invalid_trigger_does_not_suppress_other_rules_or_replay_history'),
    'OUT-03': ('partial','cancelled_export_preserves_destination_and_replacement_preserves_export'),
    'CFG-04': ('partial','source_tables_and_view_round_trip'),
    'NAV-06': ('partial','shared_v1_fixture_for_memory_and_disk'),
    'E2E-05': ('partial','shared_v1_fixture_for_memory_and_disk'),
    'CAP-01': ('partial','actual_command_outputs_all_rows_regardless_of_retention'),
    'CAP-02': ('pass','actual_command_outputs_all_rows_regardless_of_retention'),
    'CAP-03': ('partial','overlapping_recordings_never_reuse_output_or_change_arguments'),
    'CAP-04': ('partial','full_volume_is_stable_while_an_unwritable_next_volume_is_retried',
               'stop_preserves_the_unterminated_tail'),
}


def wide_case():
    name='wide_line_through_the_public_file_and_export_interfaces'
    build=run(['cargo','test','--release','--locked','-p','logbat-session','--test','backend_v1',
               '--no-run','--message-format=json'],timeout=1200)
    exe=next(j['executable'] for line in build.splitlines() if line.startswith('{')
             for j in [json.loads(line)] if j.get('target',{}).get('name')=='backend_v1' and j.get('executable'))
    with subprocess.Popen([exe,name,'--ignored','--exact'],stdout=subprocess.PIPE,stderr=subprocess.STDOUT,
                          text=True) as proc:
        mem=Path('/proc')/str(proc.pid)/'status';peak=0
        free=shutil.disk_usage(tempfile.gettempdir()).free
        start=time.monotonic()
        while proc.poll() is None:
            if time.monotonic()-start>1200:
                proc.kill()
                raise TimeoutError('wide-offset test timed out')
            try:
                for line in mem.read_text().splitlines():
                    if line.startswith('VmHWM:'):peak=max(peak,int(line.split()[1]))
            except FileNotFoundError:pass
            time.sleep(.1)
        out=proc.stdout.read()
        if proc.returncode:raise RuntimeError(out)
    return out,{'test':name,'testProcessPeakRSSKiB':peak or None,
                'freeTemporaryDiskDuringTestBytes':free,'exportBytes':2**32+22,
                'peakSource':'Linux /proc process VmHWM'}


def collect(args, work):
    data = work / "data"
    cmd = [sys.executable, HERE / "fixtures.py", "prepare", data]
    if args.sample:
        cmd += ["--sample", args.sample.resolve()]
    run(cmd)
    raw = probe_model(data, work)
    peer = reference(args, work, data)
    with (HERE/'runs.csv').open(encoding='utf-8-sig', newline='') as f:
        rows = {r['编号']: {'status':'not_run','definition':r['定义文件']} for r in csv.DictReader(f)}
    if len(rows) != 119:
        raise ValueError(f"expected 119 unique IDs, got {len(rows)}")

    def check(case, status, observed, expected):
        rows[case].update(status=status if observed == expected else 'failed_check',
                          observed=observed, expected=expected)
    def subset(case, status, expected):
        check(case, status, {k:raw[k] for k in expected}, expected)

    if args.sample:
        # Derive the oracle from the official input independently of either application.
        lines=(data/'upstream.log').read_bytes().splitlines()
        assert len(lines)==78 and lines[-1]==b''
        fields=[line.split(None,6) for line in lines]
        ids={'all':range(78),'runtime':[i for i,line in enumerate(lines) if b'RuntimeException' in line],
             'binder':[i for i,f in enumerate(fields) if len(f)>5 and f[5]==b'Binder'],
             'warning':[i for i,f in enumerate(fields) if not f or f[4] in (b'W',b'E',b'F')]}
        expected={k:','.join(map(str,v)) for k,v in ids.items()}
        assert list(map(len,ids.values())) == [78,11,33,45]
        subset('FILE-01','pass',expected)
    subset('FILE-02','partial',{'rows-empty.log':'0','rows-append.log':'1','bytes-append.log':'true'})
    subset('FILE-05','partial',{'rows-bare-cr.log':'1','bytes-bare-cr.log':'true'})
    subset('OUT-04','partial',{'bytes-mixed.bin':'true'})
    subset('FMT-01','partial',{'first-fields':'01-02|10:00:00.000|101|11|I|Net|timeout reach',
                             'short-fields':'||||||broken row'})
    subset('FMT-02','pass',{'long-row':'true'})
    subset('FMT-04','pass',{'zygote':'0','package':'1'})
    subset('FLT-01','pass',{'all-six':'0,1,2,3,4,5','timeout':'0,1','either':'0,1,3','clear':'0,1,2,3,4,5'})
    subset('FLT-02','partial',{'inline':'0'})
    subset('FLT-04','partial',{'warn-six':'1,3,5','err-six':'3,5','clear':'0,1,2,3,4,5'})
    subset('FLT-06','partial',{'unicode':'4','ascii':'0,1'})
    subset('FLT-07','partial',{'lookbehind':'rejected; retained'})
    subset('FLT-08','partial',{'color':'0,1'})
    subset('FLT-10','partial',{'invalid':'rejected; retained','gone':''})
    rows['FLT-10'].update(literal_pipe_observed=raw['literal-pipe'], literal_pipe_allowed=['4','rejected; retained'])
    if raw['literal-pipe'] not in rows['FLT-10']['literal_pipe_allowed']:
        rows['FLT-10']['status']='failed_check'
    subset('NAV-01','partial',{'with-bookmark':'0,1,2','only-bookmark':'2'})
    subset('NAV-03','partial',{'find':'Some(2)'})
    subset('OUT-01','partial',{'filtered-export':'timeout reach\\ntimeout ignore\\n'})
    if peer:
        cases={'FILE-01':('all','runtime','binder','warning'),'FMT-04':('zygote','package'),
               'FLT-01':('timeout',),'FLT-02':('inline',),'FLT-06':('unicode',),'FLT-08':('color',)}
        for case,names in cases.items():
            if case=='FILE-01' and not args.sample:continue
            rows[case]['lognote']={k:peer[k] for k in names}
            if any(raw[k]!=peer[k] for k in names):
                rows[case]['status']='failed_check'
    output=run(['cargo','test','--locked','--release','-p','logbat-session'])
    wide={}
    if args.wide:
        detail,wide=wide_case()
        output+='\n'+detail
    tests={m.group(1).split('::')[-1] for m in re.finditer(r'^test ([\w:]+) \.\.\. ok$',output,re.M)}
    for case,(status,*names) in TESTS.items():
        present=[k for k in names if k in tests]
        if present:
            rows[case].update(status=status if present==names else 'partial',tests=present)
    if wide:
        rows['STORE-06']['observed']=wide
        if 'tests' in rows['STORE-06'] and wide['testProcessPeakRSSKiB']:
            rows['STORE-06']['status']='pass'
    return {'scope':'Linux Rust public session API + named Rust tests. failed_check compares raw v1 with product expectations; client or platform verdicts require their own run.',
            'system':platform.platform(), 'rustc':run(['rustc','--version']).strip(),
            'lognote_jar_sha256':JAR_SHA if peer else None, 'fixtures':{p.name:sha(p) for p in sorted(data.iterdir())},
            'summary':dict(sorted(Counter(r['status'] for r in rows.values()).items())), 'scenarios':rows}


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--sample',type=Path,help='pinned official test_log.txt')
    p.add_argument('--jar',type=Path,help='pinned LogNote 1.2 #26 JAR; requires an X display')
    p.add_argument('--java',default='java',help='JDK 17+ launcher with Swing and jdk.compiler')
    p.add_argument('--wide',action='store_true',help='also stream and export a real >4 GiB input')
    p.add_argument('--output',required=True,type=Path)
    args=p.parse_args()
    with tempfile.TemporaryDirectory(prefix="logbat-acceptance-") as name:
        result=collect(args, Path(name))
    args.output.write_text(json.dumps(result,ensure_ascii=False,indent=2)+'\n',encoding='utf-8')
    print(result['summary'])
    return 1 if 'failed_check' in result['summary'] else 0


if __name__=='__main__':
    sys.exit(main())
