"""Same-display pixel timing for the shipping LogNote GUI and the real Logbat GUI."""
import argparse
import hashlib
import json
import os
from collections import deque
from pathlib import Path
import queue
import shutil
import signal
import subprocess
import tempfile
import threading
import time
import zlib

from PIL import Image, ImageGrab
from playwright.sync_api import sync_playwright

from measure import ROOT, FIXTURES, fingerprint, until


def screen():
    return ImageGrab.grab(xdisplay=os.environ['DISPLAY']).convert('RGB')


def patches(frame, rects):
    return tuple(hashlib.sha256(frame.crop((x,y,x+w,y+h)).tobytes()).hexdigest()
                 for x,y,w,h in rects)


def observe(stage, operation, output, prefix):
    # Reference patches are chosen from the real viewports after layout settles;
    # keep the preceding frames so selection/open latency includes drawing.
    frames = []
    finished = threading.Event()
    def sample():
        while not finished.is_set():
            frame=screen()
            stamp=time.time_ns()/1e6
            frames.append((stamp,frame.size,zlib.compress(frame.tobytes(),1)))
            finished.wait(.012)
    before=screen()
    thread=threading.Thread(target=sample)
    thread.start()
    try:
        start,rects=operation(stage)
        time.sleep(1.0)
    finally:
        finished.set()
        thread.join()
    stable=screen()
    frames.append((time.time_ns()/1e6,stable.size,zlib.compress(stable.tobytes(),1)))
    expected=patches(stable,rects)
    if expected==patches(before,rects):
        raise ValueError(f'{prefix}/{stage}: chosen screen region did not change')
    valid=[]
    for stamp, size, compressed in frames:
        if stamp<start:
            continue
        image=Image.frombytes('RGB',size,zlib.decompress(compressed))
        valid.append((stamp, patches(image,rects)==expected))
    first=next((i for i,(_,ok) in enumerate(valid) if ok),None)
    if first is None:
        raise ValueError(f'{prefix}/{stage}: viewport never had the verified pixels')
    if prefix.endswith('-1'):
        stable.save(output/(prefix+'-'+stage+'.png'))
    return {'stage':stage,'first_matching_capture_ms':valid[first][0]-start,
            'previous_sample_ms':0 if first==0 else valid[first-1][0]-start,
            'reference_sha256':expected,'regions_xywh':rects,
            'samples':[[round(t-start,3),ok] for t,ok in valid]}


def java_run(args, work, run):
    jar=work/'LogNote.jar'
    shutil.copy2(args.jar,jar)
    (work/'lognote.xml').write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!DOCTYPE properties SYSTEM "http://java.sun.com/dtd/properties.dtd">\n'
        '<properties><entry key="CONFIG_VERSION">4</entry>'
        '<entry key="VIEW_COLUMN_MODE">true</entry><entry key="LOG_LEVEL">1</entry></properties>')
    proc=subprocess.Popen([args.java,'-Xms96m','-Xmx1536m','-Duser.home='+str(work),
                           '-cp',os.pathsep.join((str(jar),str(args.classes))),
                           'VisibleLogNote',str(args.fixture)],cwd=work,
                          stdin=subprocess.PIPE,stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT,text=True)
    responses=queue.Queue()
    diagnostics=deque(maxlen=12)
    def read():
        for line in proc.stdout:
            if line.startswith('BENCH '): responses.put(line.strip().split()[1:])
            else: diagnostics.append(line.strip())
        responses.put(None)
    thread=threading.Thread(target=read,daemon=True)
    thread.start()
    try:
        if responses.get(timeout=30)!=['ready']:raise RuntimeError('LogNote startup failed')
        def operation(stage):
            proc.stdin.write(stage+'\n');proc.stdin.flush()
            reply=responses.get(timeout=50)
            if not reply or reply[0]!=stage:raise RuntimeError(f'LogNote failed in {stage}: {list(diagnostics)}')
            return float(reply[1]),[list(map(int,r.split(','))) for r in reply[2:]]
        return [observe(s,operation,args.output,f'lognote-{run}') for s in ('open','filter')]
    finally:
        if proc.poll() is None:
            proc.stdin.write('done\n');proc.stdin.flush()
            try:proc.wait(timeout=4)
            except subprocess.TimeoutExpired:proc.kill();proc.wait()
        thread.join(timeout=2)


def browser_run(args, work, run):
    with subprocess.Popen([args.python,str(args.host),'--bridge',str(args.bridge)],
                          cwd=work,env={**os.environ,'XDG_CONFIG_HOME':str(work/'config')},
                          stdout=subprocess.PIPE,text=True) as proc:
        try:
            origin=proc.stdout.readline().strip()
            with sync_playwright() as pw:
                browser=pw.chromium.launch(headless=False,executable_path=args.chromium,
                            args=['--no-sandbox','--disable-dev-shm-usage','--window-size=1440,900',
                                  '--window-position=0,0','--force-device-scale-factor=1'])
                try:
                    page=browser.new_page(no_viewport=True)
                    page.add_init_script("""document.addEventListener('change',e=>{
                       if(e.target.id==='picker'||e.target.id==='quickLevel')
                         window.pixelStart=performance.timeOrigin+performance.now();
                    },true);""")
                    page.goto(origin)
                    with page.expect_file_chooser() as fc:
                        page.locator('#launch [data-do=open]').click()
                    def operation(stage):
                        if stage=='open':
                            fc.value.set_files(args.fixture)
                        else:
                            page.locator('#quickLevel').select_option('I')
                        count=400000 if stage=='open' else 274988
                        until(page,"""k=>document.querySelector('.pane .count')?.textContent.replaceAll(',','')===String(k)
                          && document.querySelector('tr[data-pane="filtered"][data-pos="1"]')?.dataset.idx===(k===400000?'1':'2')
                          && document.querySelector('tr[data-pane="full"][data-pos="1"]')?.dataset.idx==='1'""",count)
                        rects=page.evaluate("""stage=> (stage==='open'?['filtered','full']:['filtered']).map(kind=>{
                            const r=document.querySelector('[data-pane="'+kind+'"]').getBoundingClientRect();
                            const x=Math.round(screenX+(outerWidth-innerWidth)/2+r.x+3);
                            const y=Math.round(screenY+(outerHeight-innerHeight)-(outerWidth-innerWidth)/2+r.y+2);
                            return [x,y,Math.min(470,Math.floor(r.width)-8),100];
                        })""",stage)
                        return page.evaluate('pixelStart'),rects
                    return [observe(s,operation,args.output,f'logbat-{run}') for s in ('open','filter')]
                finally:browser.close()
        finally:
            proc.send_signal(signal.SIGINT)
            try:proc.wait(timeout=8)
            except subprocess.TimeoutExpired:proc.kill();proc.wait()


def main():
    import sys
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--fixture',type=Path,required=True)
    p.add_argument('--jar',type=Path,required=True)
    p.add_argument('--classes',type=Path,required=True)
    p.add_argument('--bridge',type=Path,default=ROOT/'target/release/logbat-bridge')
    p.add_argument('--baseline-client',type=Path,help='optional earlier client/ directory')
    p.add_argument('--baseline-bridge',type=Path,help='release executable for the earlier client')
    p.add_argument('--java',default='java')
    p.add_argument('--chromium',default='/usr/bin/chromium')
    p.add_argument('--output',type=Path,required=True)
    p.add_argument('--pairs',type=int,default=3)
    args=p.parse_args();args.python=sys.executable
    for k in ('fixture','jar','classes','bridge','output'):
        setattr(args,k,getattr(args,k).resolve())
    assert fingerprint(args.fixture)==FIXTURES['400k.log'][2]
    assert fingerprint(args.jar)=='35f6ef054ef4e3b2546c8a01deb0dc81e31b0e7f77cf5ab4280758e9078bc4ff'
    args.output.mkdir(parents=True,exist_ok=True)
    with tempfile.TemporaryDirectory() as snapshot, (args.output/'gui-pairs.jsonl').open('w') as out:
        srcs=[*sorted((ROOT/'client').glob('*.js')),*sorted((ROOT/'client').glob('*.py')),
              ROOT/'client/index.html',ROOT/'client/style.css',args.bridge]
        for src in srcs:shutil.copy2(src,Path(snapshot)/src.name)
        files={p.name:fingerprint(Path(snapshot)/p.name) for p in srcs}
        args.host=Path(snapshot)/'serve.py';args.bridge=Path(snapshot)/args.bridge.name
        order=[('lognote',java_run,args,{'LogNote.jar':fingerprint(args.jar),
               'VisibleLogNote.class':fingerprint(args.classes/'VisibleLogNote.class')}),
               ('logbat',browser_run,args,files)]
        if args.baseline_client or args.baseline_bridge:
            if not (args.baseline_client and args.baseline_bridge):
                p.error('supply both baseline paths')
            old=argparse.Namespace(**vars(args))
            old.output=args.output/'baseline'
            old.output.mkdir(exist_ok=True)
            old.host=args.baseline_client.resolve()/'serve.py'
            old.bridge=args.baseline_bridge.resolve()
            baseline=[old.host.parent/src.name for src in srcs[:-1]]+[old.bridge]
            order.append(('baseline',browser_run,old,{p.name:fingerprint(p) for p in baseline}))
        for i in range(args.pairs):
            if i:
                order=order[1:]+order[:1]
            for name,fn,config,code in order:
                with tempfile.TemporaryDirectory() as work:
                    metrics=fn(config,Path(work),i+1)
                out.write(json.dumps({'engine':name,'pair':i+1,'metrics':metrics,
                    'code':code},ensure_ascii=False)+'\n')
                out.flush()
                print(i+1,name,[(s['stage'],round(s['first_matching_capture_ms'],1)) for s in metrics],flush=True)


if __name__=='__main__':
    main()
