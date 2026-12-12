"""Measure the shipped loopback client using a real Chromium file chooser and Rust bridge."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import random
import shutil
import tempfile
import signal
import subprocess
import sys
import time

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = {
    '400k.log': (400000, 274988, '1b57a634ba462feca412412bf87a343c4b6c2df3b4f9e83a2d211ebdcd56871e'),
    '1m.log': (1000000, 687470, '946435a420c4b285bdd994b9e297a34935a6aab689e66c0a798589550e87b21d'),
}
OBSERVE = """
window.clientBench = {changed:null, inserted:null, raf2:null};
document.addEventListener('change', e => {
  if (e.target.id === 'picker') clientBench.changed = performance.now();
}, true);
document.addEventListener('DOMContentLoaded', () => {
  new MutationObserver(() => {
    if (clientBench.changed == null || clientBench.inserted != null) return;
    if (!['full','filtered'].every(k=>document.querySelector('tr[data-pane="'+k+'"]'))) return;
    clientBench.inserted = performance.now();
    requestAnimationFrame(() => requestAnimationFrame(() => clientBench.raf2=performance.now()));
  }).observe(document.body,{childList:true,subtree:true});
});
"""
VISIBLE = """() => {
  const sc=document.querySelector('[data-scroll="full"]'), r=sc.getBoundingClientRect();
  const top=sc.querySelector('thead').getBoundingClientRect().bottom;
  const visible=[...sc.querySelectorAll('tr[data-idx]')].filter(tr=>{
    const box=tr.getBoundingClientRect();
    return box.bottom>Math.max(top,r.top) && box.top<r.bottom;
  });
  return {first:visible.length?Number(visible[0].dataset.idx):null,
          last:visible.length?Number(visible.at(-1).dataset.idx):null,
          rendered:sc.querySelectorAll('tr[data-idx]').length};
}"""


def fingerprint(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def quantiles(values):
    ordered = sorted(values)
    return {f'p{q}': ordered[math.ceil(q*len(ordered)/100)-1] for q in (50, 95)}


def seconds():
    return time.monotonic_ns()/1e6


def memory(pid):
    root = Path('/proc', str(pid))
    try:
        result = {}
        for line in (root/'smaps_rollup').read_text().splitlines():
            fields = line.split()
            if fields[0] in ('Pss:', 'Rss:'):
                result[fields[0][:-1].lower()+'_kib'] = int(fields[1])
        return result
    except (FileNotFoundError, ProcessLookupError, PermissionError):
        return {}


def process_memory(browser, server):
    protocol = browser.new_browser_cdp_session()
    try:
        processes = [(p['id'],p['type']) for p in protocol.send('SystemInfo.getProcessInfo')['processInfo']]
    finally:
        protocol.detach()
    for status in Path('/proc').glob('[0-9]*/status'):
        try:
            if f'PPid:\t{server.pid}\n' in status.read_text():
                processes.append((int(status.parent.name),'bridge'))
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
    processes.append((server.pid,'http'))
    return [{'type':kind, **memory(pid)} for pid,kind in processes]


def until(page, script, arg=None, timeout=120):
    deadline=time.monotonic()+timeout
    while not page.evaluate(script,arg):
        if time.monotonic()>=deadline:
            raise RuntimeError(f"timed out: {page.locator('body').inner_text()[-600:]}")
        page.wait_for_timeout(10)


def measure(args, pw, path, total, kept, run):
    start = seconds()
    proc = subprocess.Popen([sys.executable, str(args.host),'--bridge',str(args.bridge)],
                            env={**os.environ,'XDG_CONFIG_HOME':str(args.host.parent/f'profile-{total}-{run}')},
                            stdout=subprocess.PIPE, text=True)
    try:
        origin = proc.stdout.readline().strip()
        if not origin.startswith('http://127.0.0.1:'):
            raise RuntimeError('local service failed to start')
        ready = seconds()-start
        browser = pw.chromium.launch(executable_path=args.chromium,
                                     args=['--no-sandbox','--disable-dev-shm-usage'])
        try:
            page = browser.new_page(viewport={'width':1440,'height':900},device_scale_factor=1)
            page.set_default_timeout(30000)
            page.add_init_script(OBSERVE)
            requests=[]
            def finished(req):
                endpoint=req.url.split('/')[-1]
                if endpoint not in ('api','upload'):
                    return
                label=(req.post_data_json or {}).get('op') if endpoint=='api' else 'upload'
                timing=req.timing
                requests.append({'op':label,'start_epoch_ms':timing['startTime'],
                                 'http_ms':timing['responseEnd'], 'to_headers_ms':timing['responseStart']})
            page.on('requestfinished',finished)
            page.goto(origin)
            opener=page.locator('#launch button[data-do=open]')
            opener.wait_for()
            base=process_memory(browser,proc)
            with page.expect_file_chooser() as chooser:
                opener.click()
            chooser.value.set_files(path)
            until(page,"()=>clientBench.raf2 !== null")
            a=page.evaluate("({ ...clientBench, origin: performance.timeOrigin })")
            image=page.screenshot()
            screenshot_returned=page.evaluate("performance.now()")-a['changed']
            if run==0:
                (args.output/('first-'+path.stem+'.png')).write_bytes(image)
            assert page.locator('[data-pane=full][data-idx="1"]').count()==1
            assert 'message  1' in page.locator('[data-pane=full][data-idx="1"]').text_content()
            assert page.locator('.pane .count').first.inner_text().replace(',','')==str(total)
            requests_at_open=list(requests)
            opened=next(r for r in requests if r['op']=='open')
            upload=next(r for r in requests if r['op']=='upload')
            epoch=a['origin']+a['changed']
            data={'file':path.name,'round':run+1,'browser':browser.version,'server_ready_ms':ready,
                  'upload_http_ms':upload['http_ms'],'open_http_ms':opened['http_ms'],
                  'file_change_to_index_ack_ms':opened['start_epoch_ms']-epoch+opened['http_ms'],
                  'file_change_to_dual_dom_ms':a['inserted']-a['changed'],
                  'file_change_to_double_raf_ms':a['raf2']-a['changed'],
                  'file_change_to_screenshot_confirmed_ms':screenshot_returned,
                  'screenshot_sha256':hashlib.sha256(image).hexdigest(),
                  'requests_at_open':requests_at_open,'empty_memory':base,
                  'opened_memory':process_memory(browser,proc)}
            # Use the ordinary level selector and the same criterion as the model benchmark.
            page.locator('#quickLevel').evaluate('el=>el.addEventListener("change",()=>clientBench.levelStart=performance.now(),{capture:true,once:true})')
            page.locator('#quickLevel').select_option('I')
            until(page,"""k=>document.querySelector('.pane .count')?.textContent.replaceAll(',','') === String(k)
               && document.querySelector('[data-pane="filtered"]')""",arg=kept,timeout=60)
            page.evaluate("()=>new Promise(done=>requestAnimationFrame(()=>requestAnimationFrame(done)))")
            data['level_action_to_sampled_frame_ms']=page.evaluate("performance.now()-clientBench.levelStart")
            data['kept']=kept
            if run==0:
                data.update(interaction(page,total,args))
            return data
        finally:
            browser.close()
    finally:
        proc.send_signal(signal.SIGINT)
        try:
            proc.wait(timeout=12)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


def interaction(page,total,args):
    sc=page.locator('[data-scroll="full"]')
    jumps=[]
    rng=random.Random(53721)
    ranks=[0,200042,total//2,total-1]+[rng.randrange(total) for _ in range(args.jumps)]
    def jump(rank):
        page.locator('.pane [data-do=jump]').click()
        page.locator('dialog input[type=number]').fill(str(rank))
        page.evaluate("""rank=>{
          const btn=document.querySelector('#dlgFoot .primary');
          clientBench.jump={start:null,end:null,expired:false};
          btn.addEventListener('click',()=>{
            const event=clientBench.jump;event.start=performance.now();
            function check(){
              const row=document.querySelector('[data-pane="full"][data-idx="'+rank+'"]');
              const sc=document.querySelector('[data-scroll="full"]');
              const rect=row?.getBoundingClientRect(), box=sc.getBoundingClientRect();
              if(!document.querySelector('dialog[open]')&&row?.getAttribute('aria-selected')==='true'
                &&rect.bottom>sc.querySelector('thead').getBoundingClientRect().bottom && rect.top<box.bottom){
                requestAnimationFrame(()=>event.end=performance.now());return;
              }
              if(performance.now()-event.start>2000){event.expired=true;return;}
              requestAnimationFrame(check);
            }
            requestAnimationFrame(check);
          },{capture:true,once:true});
        }""",rank)
        page.locator('#dlgFoot .primary').click()
        until(page,"()=>clientBench.jump.end!==null||clientBench.jump.expired",timeout=6)
        event=page.evaluate("clientBench.jump")
        if page.locator('dialog[open]').count():
            page.keyboard.press('Escape')
        seen=page.evaluate(VISIBLE)
        return {'target':rank,'click_to_visible_frame_ms':None if event['expired'] else event['end']-event['start'],
                'in_view':seen['first'] is not None and seen['first']<=rank<=seen['last'], **seen}
    for rank in ranks:
        jumps.append(jump(rank))
    # Thirty seconds of browser mouse wheel input. JS rAF intervals measure frame
    # opportunities, while sampled viewport checks detect absent rendered rows.
    segments=[]
    for region,rank,sign in [('start',0,1),('middle',total//2,1),('end',total-1,-1)]:
        check=jump(rank)
        sc.hover()
        page.evaluate("""()=>{
          clientBench.frames=[];clientBench.blankSamples=0;clientBench.samples=0;
          let last=performance.now();function tick(now){
            clientBench.frames.push(now-last);last=now;
            if(clientBench.frames.length%10===0){
              const r=document.querySelector('[data-scroll="full"]').getBoundingClientRect();
              const n=document.elementFromPoint(r.x+r.width*.55,r.y+r.height*.5);
              clientBench.samples++;if(!n?.closest('tr[data-idx]'))clientBench.blankSamples++;
            }
            clientBench.job=requestAnimationFrame(tick);
          }clientBench.job=requestAnimationFrame(tick);
        }""")
        start=seconds()
        ticks=0
        while seconds()-start<args.scroll_seconds*1000/3:
            page.mouse.wheel(0,126*sign)
            page.wait_for_timeout(45)
            ticks+=1
        fps=page.evaluate("""()=>{cancelAnimationFrame(clientBench.job);return {
          frame_intervals_ms:clientBench.frames.slice(1),viewport_samples:clientBench.samples,
          blank_viewport_samples:clientBench.blankSamples};}""")
        segments.append({'region':region,'start':check,'wheel_events':ticks,
                         'wheel_duration_ms':seconds()-start,**fps})
    intervals=[ms for s in segments for ms in s['frame_intervals_ms']]
    return {'jumps':jumps,'scroll':segments,'frame_ms':quantiles(intervals)}



def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--fixtures',type=Path,required=True)
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--bridge',type=Path,default=ROOT/'target/release/logbat-bridge')
    parser.add_argument('--chromium',default='/usr/bin/chromium')
    parser.add_argument('--rounds',type=int,default=3)
    parser.add_argument('--jumps',type=int,default=100)
    parser.add_argument('--scroll-seconds',type=int,default=30)
    args=parser.parse_args()
    args.output.mkdir(parents=True,exist_ok=True)
    srcs=[*sorted((ROOT/'client').glob('*.js')),*sorted((ROOT/'client').glob('*.py')),
          ROOT/'client/index.html',ROOT/'client/style.css',args.bridge]
    manifest={'system':platform.uname()._asdict(),'clock':'monotonic/performance.now',
              'input_hashes':{},'code_before':{p.name:fingerprint(p) for p in srcs}}
    for name,(_,_,sha) in FIXTURES.items():
        path=args.fixtures/name
        assert fingerprint(path)==sha
        manifest['input_hashes'][name]={'sha256':sha,'bytes':path.stat().st_size}
    with tempfile.TemporaryDirectory() as snapshot, sync_playwright() as pw, (args.output/'samples.jsonl').open('w') as dst:
        # Pin the exact already-built product so concurrent reviews cannot mix versions across rounds.
        for file in srcs: shutil.copy2(file, Path(snapshot)/file.name)
        if {p.name:fingerprint(Path(snapshot)/p.name) for p in srcs}!=manifest['code_before']:
            raise RuntimeError('source changed while pinning the product snapshot')
        args.bridge=Path(snapshot)/args.bridge.name
        args.host=Path(snapshot)/'serve.py'
        for r in range(args.rounds):
            order=list(FIXTURES.items())
            if r%2:order.reverse()
            for name,(n,k,_) in order:
                sample=measure(args,pw,args.fixtures/name,n,k,r)
                dst.write(json.dumps(sample,ensure_ascii=False)+'\n')
                dst.flush()
                print(name,r+1,'first display screenshot',sample['file_change_to_screenshot_confirmed_ms'],flush=True)
    manifest['code_after']={p.name:fingerprint(p) for p in srcs}
    (args.output/'environment.json').write_text(json.dumps(manifest,indent=2)+'\n')


if __name__=='__main__':
    main()
