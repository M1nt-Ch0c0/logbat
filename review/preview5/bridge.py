"""Time desktop JSON requests through a release bridge. Require exact results."""
import argparse
import csv
import json
from pathlib import Path
import subprocess
from time import perf_counter_ns


def bench(binary, path, writer):
    data = path.read_bytes().splitlines()
    total = len(data)
    level = sum(len(cols := row.split(None, 6)) < 7 or cols[4] not in (b'V', b'D') for row in data)
    expected = [i for i, row in enumerate(data) if b'MESSAGE  9999' in row.upper()]
    with subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        session = None

        def send(name, op, **options):
            if session:
                options['session'] = session
            request = json.dumps(dict(options, op=op)).encode() + b'\n'
            start = perf_counter_ns()
            proc.stdin.write(request)
            proc.stdin.flush()
            result = json.loads(proc.stdout.readline())
            elapsed = perf_counter_ns() - start
            assert result.get('ok'), result
            if run:
                writer.writerow([path.stem, run, name, elapsed, result.get('matched', result.get('id'))])
            return result

        run = 0
        opened = send('open', 'open', paths=[str(path)])
        assert opened['total'] == total
        session = opened['session']
        for run in range(6):
            assert send('info', 'filter', rules=[], level='I')['matched'] == level
            assert send('clear', 'filter', rules=[])['matched'] == total
            for field in ('raw', 'msg'):
                rule = dict(field=field, pattern='MESSAGE  9999')
                assert send(field, 'filter', rules=[rule])['matched'] == len(expected)
                rows = send(field + '_page', 'page', start=0, scope='filtered', limit=512)['rows']
                assert [row['id'] for row in rows] == expected
            for backward in (False, True):
                direction = 'prev' if backward else 'next'
                result = send(direction, 'find', scope='full', pattern='NoSuchWord',
                              backwards=backward)
                assert result['id'] is None and result['offset'] is None
        proc.stdin.close()
        assert proc.wait(timeout=5) == 0


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('bridge', type=Path)
    parser.add_argument('fixtures', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    with args.output.open('w') as out:
        writer = csv.writer(out, lineterminator='\n')
        writer.writerow(['input', 'round', 'request', 'ns', 'result'])
        for name in ('400k.log', '1m.log'):
            bench(args.bridge, args.fixtures / name, writer)
