"""Compare Preview 5 and 6 desktop replies and exports on acceptance/fixtures.py's 1m.log."""
from argparse import ArgumentParser
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import random
from statistics import median
from subprocess import PIPE, Popen
from tempfile import TemporaryDirectory
from time import perf_counter_ns


def request(proc, **params):
    data = json.dumps(params).encode() + b'\n'
    start = perf_counter_ns()
    proc.stdin.write(data)
    proc.stdin.flush()
    raw = proc.stdout.readline()
    ms = (perf_counter_ns() - start) / 1e6
    reply = json.loads(raw)
    if not reply['ok']:
        raise RuntimeError(reply)
    return ms, raw, reply


def measure(args, directory, stack):
    data_hash = hashlib.sha256(args.input.read_bytes()).hexdigest()
    if data_hash != '946435a420c4b285bdd994b9e297a34935a6aab689e66c0a798589550e87b21d':
        raise ValueError('expected acceptance fixture 1m.log')
    engines = {}
    for version, binary in [('preview5', args.before), ('preview6', args.after)]:
        proc = stack.enter_context(Popen([binary.resolve()], stdin=PIPE, stdout=PIPE))
        opened = request(proc, op='open', paths=[str(args.input.resolve())])[2]
        session = opened['session']
        status = request(proc, op='filter', session=session, rules=[], level='I')[2]
        assert opened['total'] == 1_000_000 and status['matched'] == 687_470
        engines[version] = proc, session
    rng = random.Random(601)
    pages = [rng.randrange(687_470 - 511) for _ in range(50)]
    metrics = {name: {'export_ms': [], 'page_ms': []} for name in engines}
    for trial in range(6):
        reference = None
        for version in list(engines)[::1 if trial % 2 == 0 else -1]:
            proc, session = engines[version]
            out = directory / f'{version}-{trial}.log'
            elapsed, _, response = request(proc, op='export', session=session, scope='filtered',
                                           format='msg', path=str(out))
            content = out.read_bytes()
            assert response['bytes'] == len(content) and content.count(b'\n') == 687_470
            replies = []
            times = []
            for start in pages:
                ms, raw, page = request(proc, op='page', session=session, scope='filtered',
                                        start=start, limit=512)
                assert page['next'] == start + 512 and len(page['rows']) == 512
                replies.append(raw)
                times.append(ms)
            if reference is None:
                reference = content, replies
            elif (content, replies) != reference:
                raise ValueError(f'output mismatch on trial {trial}')
            if trial:
                metrics[version]['export_ms'].append(round(elapsed, 3))
                metrics[version]['page_ms'].append(round(median(times), 3))
    return dict(input_sha256=data_hash, export_sha256=hashlib.sha256(content).hexdigest(),
                export_bytes=len(content), pages_sha256=hashlib.sha256(b''.join(replies)).hexdigest(),
                rounds=metrics)


if __name__ == '__main__':
    parser = ArgumentParser(description=__doc__)
    for name in ['before', 'after', 'input']:
        parser.add_argument(name, type=Path)
    with TemporaryDirectory() as tmp, ExitStack() as stack:
        print(json.dumps(measure(parser.parse_args(), Path(tmp), stack), indent=2))
