"""Perform Linux Chromium desktop operations against the real local service and bridge."""
import argparse
from collections import Counter
from contextlib import contextmanager
import csv
import json
import os
from pathlib import Path
import platform
import signal
import shutil
import math
import random
import subprocess
import sys
import tempfile
import time

from playwright.sync_api import sync_playwright
from client_checks import adb_fixture, require
from fixtures import record
from run import HERE, ROOT, run, sha


class Window:
    def __init__(self, browser, url, data):
        self.ctx=browser.new_context(viewport={'width':1440,'height':900},accept_downloads=True,
                                     permissions=['clipboard-read','clipboard-write'])
        self.p=self.ctx.new_page()
        self.p.set_default_timeout(4000)
        self.errors=[]
        self.p.on('pageerror', lambda err:self.errors.append(str(err)))
        self.network=Counter()
        def count(response):
            if response.request.url.endswith('/api'):
                body=response.request.post_data_json
                if isinstance(body,dict): self.network[(body.get('op'),response.status)]+=1
        self.p.on('response',count)
        self.p.goto(url,wait_until='networkidle')
        self.data=data

    def act(self, action):
        self.p.locator(f'button[data-do="{action}"]:visible').first.click()

    def menu(self,name,action):
        self.p.locator(f'[data-menu="{name}"]').click()
        self.p.locator(f'#pop [data-do="{action}"]').click()

    def load(self,name='six.log',expected=6):
        before=self.p.locator('#sourceTabs .srcTab').count()
        self.p.locator('#picker').set_input_files(self.data/name)
        self.p.wait_for_function("n=>document.querySelectorAll('#sourceTabs .srcTab').length===n",arg=before+1,timeout=180000)
        self.p.wait_for_function("n=>document.querySelector('[aria-label=\"全文上下文\"] .count')?.textContent.replaceAll(',','')===String(n)",arg=expected)
        if expected:self.p.locator('[data-pane="full"][data-idx="0"]').wait_for()

    def ids(self,expected,pane='filtered'):
        self.p.wait_for_function("""([kind,ids])=>JSON.stringify([...document.querySelectorAll('tr[data-pane="'+kind+'"]')].map(r=>Number(r.dataset.idx)))===JSON.stringify(ids)""",arg=[pane,expected])
        return expected

    def row(self,i,pane='filtered'):
        return self.p.locator(f'tr[data-pane="{pane}"][data-idx="{i}"]')

    def condition(self,pattern,index=0,field='msg',regex=False,exclude=False):
        if self.p.locator('.conditionRow').count()<=index:self.act('addFilter')
        self.p.locator(f'[data-filter="{index}:field"]').select_option(field)
        self.p.locator(f'[data-filter="{index}:exclude"]').select_option('yes' if exclude else 'no')
        flag=self.p.locator(f'[data-do="regexFlag:{index}"]')
        if (flag.get_attribute('aria-pressed')=='true')!=regex:flag.click()
        self.p.locator(f'[data-filter="{index}:pattern"]').fill(pattern)

    def export(self,scope='filtered',fmt='msg'):
        self.menu('文件','export');self.p.locator('#expScope').select_option(scope);self.p.locator('#expFmt').select_option(fmt)
        with self.p.expect_download() as info:self.act('submit')
        return Path(info.value.path()).read_bytes()


def daily(w):
    w.load();w.row(2,'full').click();w.menu('编辑','bookmark')
    w.condition('timeout');w.ids([0,1,2]);w.menu('筛选','onlyBooks');w.ids([2]);w.menu('筛选','onlyBooks');w.ids([0,1,2])
    w.row(2,'full').click();w.menu('编辑','bookmark');w.ids([0,1])
    w.menu('编辑','find');w.p.locator('#findQ').fill('idle');w.p.locator('#findScope').select_option('full')
    w.act('submit');w.p.locator('tr[data-pane="full"][data-idx="2"][aria-selected="true"]').wait_for()
    w.ids([0,1]);require(w.export(),b'timeout reach\ntimeout ignore\n')
    for op in ['open','page','filter','find','bookmark','export']:
        if not w.network[(op,200)]:raise AssertionError(f'missing successful {op} bridge request')
    return [0,1,2]


def navigation(w):
    w.load();w.condition('timeout');w.ids([0,1]);w.row(1).click();w.act('locate')
    w.p.locator('tr[data-pane="full"][data-idx="1"][aria-selected="true"]').wait_for();w.ids(list(range(6)),'full')
    w.ids([0,1]);return '原行 1，前后为 0 与 2'


def layouts(w):
    w.load();w.condition('idle');w.ids([2]);w.menu('视图','rotate');w.menu('视图','swapPanes')
    require(w.p.locator('.pane').first.get_attribute('aria-label'),'全文上下文');w.ids([2])
    w.act('filtered');require(w.p.locator('tr[data-pane="full"]').count(),0)
    w.act('both');w.ids(list(range(6)),'full');w.ids([2]);return 'rotated, swapped, hidden and restored'


def error_filter(w):
    w.load();w.condition('timeout',regex=True);w.ids([0,1]);w.condition('[',regex=True);w.p.locator('#quickStatus.error').wait_for();w.ids([0,1])
    w.condition(r'alpha\|beta',regex=True);w.ids([4]);w.condition('panic',regex=True);w.ids([3]);return [[0,1],[4],[3]]


def color_find(w):
    w.load();w.condition('timeout');w.ids([0,1]);w.menu('着色','newColor')
    w.p.locator('#colorName').fill('reach');w.p.locator('#colorPattern').fill('reach');w.act('submit')
    w.p.keyboard.press('Escape')
    w.p.wait_for_function("()=>document.querySelector('tr[data-pane=filtered][data-idx=\"0\"] mark')?.textContent==='reach'")
    w.menu('编辑','find');w.p.locator('#findQ').fill('ignore');w.p.locator('#findScope').select_option('filtered');w.act('submit')
    w.p.locator('tr[data-pane="filtered"][data-idx="1"][aria-selected="true"]').wait_for();w.ids([0,1])
    return '在 0 着色 reach，查找到 1，筛选仍保留两行'


def long_detail(w):
    w.load('long.log',2);w.row(0,'full').click();w.p.keyboard.press('Enter')
    node=w.p.locator('#dlg .details');node.wait_for()
    raw=(w.data/'long.log').read_bytes().splitlines()[0].decode()
    sample='中🙂e\u0301'
    if w.p.locator('#lineText').count():
        for term in ['BEGIN',sample,'MID','END']:
            w.p.locator('#lineText').fill(term);w.act('lineFind')
            w.p.wait_for_function("s=>document.querySelector('#lineContent mark')?.textContent===s",arg=term)
            if term==sample:
                node.locator('mark').evaluate("(el)=>{const r=document.createRange();r.selectNodeContents(el);const s=getSelection();s.removeAllRanges();s.addRange(r)}")
                w.p.keyboard.press('Control+c');require(w.p.evaluate("navigator.clipboard.readText()"),sample)
    else:
        require(node.text_content(),raw)
        node.evaluate("""(el,s)=>{const t=el.firstChild,i=t.textContent.indexOf(s),r=document.createRange();r.setStart(t,i);r.setEnd(t,i+s.length);const sel=getSelection();sel.removeAllRanges();sel.addRange(r)}""",sample)
        w.p.keyboard.press('Control+c');require(w.p.evaluate("navigator.clipboard.readText()"),sample)
    w.p.keyboard.press('Escape');w.p.locator('tr[data-pane="full"][data-idx="0"][aria-selected=true]').wait_for()
    require(w.row(1,'full').locator('td').last.text_content(),'after')
    return {'bytes':len(raw.encode()),'clipboard':sample}


def empty_then_open(w):
    w.load();w.row(2,'full').click();w.load('append.log',1);w.ids([0],'full')
    require(w.row(0,'full').locator('td').last.text_content(),'new-line')
    w.load('empty.log',0);w.ids([],'full');return [6,1,0]


def format_roundtrip(w):
    w.load();require(w.row(5,'full').locator('td').last.text_content(),'broken row')
    w.menu('视图','columns');w.p.locator('#colMode').select_option('raw');w.act('submit')
    expected=(w.data/'six.log').read_bytes().splitlines()[0].decode()
    w.p.wait_for_function("txt=>document.querySelector('tr[data-pane=full][data-idx=\"0\"] td:last-child')?.textContent===txt",arg=expected)
    return expected


def find_filtered(w):
    w.load();w.condition('timeout');w.ids([0,1])
    for scope in ['full','filtered']:
        w.menu('编辑','find');w.p.locator('#findQ').fill('idle');w.p.locator('#findScope').select_option(scope);w.act('submit')
        if scope=='full':w.p.locator('tr[data-pane="full"][data-idx="2"][aria-selected="true"]').wait_for()
        else:w.p.locator('#dlgError').wait_for()
    w.ids([0,1]);return '全文定位 2，筛选无结果'


def fmt_export(w):
    w.load();w.condition('timeout');w.ids([0,1]);require(w.export(),b'timeout reach\ntimeout ignore\n')
    lines=(w.data/'six.log').read_bytes().splitlines(keepends=True)
    require(w.export('full','raw'),b''.join(lines));require(w.export('filtered','raw'),b''.join(lines[:2]));return [6,2]


def usb(w):
    w.menu('采集','capture')
    w.p.locator('#liveSerial').select_option('fixture-01')
    w.p.locator('#livePackage').select_option('com.example.audit');w.p.locator('#livePart').fill('2')
    w.p.locator('[data-capture=start]').click()
    w.row(4,'full').wait_for();w.menu('采集','stop')
    links=w.p.locator('#liveResult a[download]');links.nth(2).wait_for()
    paths=[]
    for i in range(3):
        with w.p.expect_download() as dl:links.nth(i).click()
        path=w.data/f'volume-{i}.log';dl.value.save_as(path);paths.append(path)
    w.p.locator('[data-capture=dismiss]').click()
    counts=[len(p.read_bytes().splitlines()) for p in paths];require(counts,[2,2,1])
    require(b''.join(p.read_bytes() for p in paths),b''.join(record(k) for k in range(5)))
    for i,path in enumerate(paths):
        w.load(path.name,counts[i])
        for j in range(counts[i]):
            require(w.row(j,'full').locator('td').last.text_content(),f'seq={2*i+j:08d}')
    return {'reopenedVolumes':counts,'checkedUid':10123}


def rtl(w):
    w.load();w.menu('视图','settings');w.p.locator('#pTheme').select_option('dark');w.p.locator('#pSize').select_option('14');w.act('submit')
    require(w.p.locator('body').get_attribute('class'),'dark')
    require(w.p.evaluate("document.body.style.getPropertyValue('--log')"),'14px')
    w.p.reload();w.p.locator('body.dark').wait_for();return 'dark + 14px retained across reload'


def invalid_jump(w):
    w.load();w.menu('编辑','jump');w.p.locator('#goNum').fill('3');w.act('submit')
    w.p.locator('tr[data-pane="full"][data-idx="3"][aria-selected=true]').wait_for()
    require(w.row(3,'full').locator('td').last.text_content(),'panic code42')
    w.menu('编辑','jump');w.p.locator('#goNum').fill('999');w.act('submit');w.p.locator('#dlgError').wait_for()
    return 'valid 3 selected; 999 rejected'


def memory_rows(w,n=400_000):
    start=time.monotonic();w.load('400k.log' if n==400000 else '1m.log',n);first=time.monotonic()-start
    docrow=n//2+42;w.menu('编辑','jump');w.p.locator('#goNum').fill(str(docrow));start=time.monotonic();w.act('submit')
    w.p.locator(f'tr[data-pane="full"][data-idx="{docrow}"][aria-selected=true]').wait_for(timeout=15000)
    ms=round((time.monotonic()-start)*1000,2);count=w.p.locator('tr[data-pane]').count()
    if count>500:raise AssertionError(f'oversized DOM {count}')
    return {'fileRows':n,'firstVisibleMs':round(first*1000,2),'jumpMs':ms,'renderedRows':count}


def scrolling(w):
    metrics=[]
    for number,name in [(400000,'400k.log'),(1000000,'1m.log')]:
        w.load(name,number)
        # A single native animation frame callback samples paint opportunities
        # while scrolling the real table from its top to bottom over 30 seconds.
        frames=w.p.locator('[data-scroll=full]').evaluate('''el=>new Promise(done=>{
            const samples=[];let start=null,prev=null;function step(t){
                if(start===null)start=t;if(prev!==null)samples.push(t-prev);prev=t;
                const p=Math.min(1,(t-start)/30000);el.scrollTop=p*(el.scrollHeight-el.clientHeight);
                if(p<1)requestAnimationFrame(step);else done(samples);
            }requestAnimationFrame(step)})''')
        # Reference raw input includes unstructured and invalid UTF-8 rows.
        # Compare rendered raw text of each selected row and its neighbors.
        w.menu('视图','columns');w.p.locator('#colMode').select_option('raw');w.act('submit')
        times=[];rng=random.Random(119);targets=[rng.randrange(1,number-1) for _ in range(100)]
        wanted={i+j for i in targets for j in [-1,0,1]}
        with (w.data/name).open('rb') as src:
            expected={k:line.rstrip(b'\r\n').decode('utf-8','replace') for k,line in enumerate(src) if k in wanted}
        for pos in targets:
            w.menu('编辑','jump');w.p.locator('#goNum').fill(str(pos));start=time.monotonic();w.act('submit')
            w.p.locator(f'tr[data-pane="full"][data-idx="{pos}"][aria-selected=true]').wait_for()
            for k in [pos-1,pos,pos+1]:require(w.row(k,'full').locator('td').last.text_content(),expected[k])
            times.append((time.monotonic()-start)*1000)
        def summary(series):
            ordered=sorted(series)
            return {'count':len(ordered),'p95Ms':round(ordered[math.ceil(.95*len(ordered))-1],2),'maxMs':round(max(series),2),'over100ms':sum(t>100 for t in series)}
        metrics.append({'rows':number,'frameIntervals':summary(frames),'submitToVerifiedRowAndNeighbors':summary(times),'seed':119})
        print('scrolling',metrics[-1],flush=True)
        w.menu('文件','closeFile')
        w.p.wait_for_function("()=>!document.querySelector('#sourceTabs .srcTab')")
    return metrics


def reload_file(w):
    path=w.data/'reload.log';path.write_bytes(b'old\n')
    w.load(path.name,1);require(w.row(0,'full').locator('td').last.text_content(),'old')
    path.write_bytes(b'new\nlast\n')
    with w.p.expect_file_chooser() as change:w.menu('文件','reload')
    change.value.set_files(path);w.ids([0,1],'full')
    require([w.row(i,'full').locator('td').last.text_content() for i in range(2)],['new','last'])
    require(w.p.locator('#sourceTabs .srcTab').count(),1)
    return {'before':['old'],'after':['new','last'],'tabs':1}


def native_filename(w):
    path=w.data/'中文 空格.log';path.write_bytes(b'old\n')
    w.load(path.name,1)
    with w.p.expect_file_chooser() as ch:w.menu('文件','open')
    ch.value.set_files([]);w.ids([0],'full')
    require(w.row(0,'full').locator('td').last.text_content(),'old')
    return {'opened':path.name,'cancelled':True}


def bulk_bookmarks(w):
    w.load();w.row(0,'full').click();w.row(3,'full').click(modifiers=['Control']);w.menu('编辑','bookmark')
    w.menu('筛选','onlyBooks');w.ids([0,3]);w.row(0).click();w.row(3).click(modifiers=['Control']);w.menu('编辑','bookmark');w.ids([])
    require(w.export('full','source'),(w.data/'six.log').read_bytes());return {'marked':[0,3],'remaining':[],'identicalExport':True}


def help_screen(w):
    w.load();w.row(2,'full').click();w.menu('帮助','help')
    text=w.p.locator('#dlg').inner_text()
    if '快捷键' not in text or '日志' not in text:raise AssertionError('help missing client actions')
    w.p.keyboard.press('Escape');w.p.locator('tr[data-pane=full][data-idx="2"][aria-selected=true]').wait_for()
    return {'helpContents':True,'selectionRetained':2}


def restarted_views(browser,args,temp,data):
    a=data/'A';b=data/'B';a.mkdir();b.mkdir()
    (a/'同名.log').write_bytes((data/'six.log').read_bytes())
    (b/'同名.log').write_bytes(b'B-LIVE\nB-NEXT\nB-LAST\n')
    with host(args,temp,'restart') as url:
        w=Window(browser,url,data)
        try:
            w.load('A/同名.log',6);w.row(2,'full').click();w.menu('编辑','bookmark');w.condition('timeout');w.ids([0,1,2])
            w.load('B/同名.log',3);w.condition('LAST');w.ids([2])
            w.menu('文件','closeFile');w.ids([0,1,2]);w.menu('文件','closeFile')
            w.p.wait_for_function("()=>!document.querySelector('#sourceTabs .srcTab')")
        finally:w.ctx.close()
    with host(args,temp,'restart') as url:
        w=Window(browser,url,data)
        try:
            w.load('B/同名.log',3);w.ids([2]);require(w.row(2).locator('td').last.text_content(),'B-LAST')
            w.load('A/同名.log',6);w.ids([0,1,2]);w.menu('筛选','onlyBooks');w.ids([2])
            require(w.row(2).locator('td').last.text_content(),'idle')
            return {'A':{'filteredWithBookmark':[0,1,2],'bookmarked':[2]},'B':{'filtered':[2],'message':'B-LAST'},'sameName':True,'freshHostProcess':True}
        finally:w.ctx.close()


def live_history(w):
    path=w.data/'live-400k-copy.log';shutil.copyfile(w.data/'400k.log',path)
    w.menu('采集','followfile');w.p.locator('#livePath').fill(str(path));w.p.locator('[data-capture=start]').click()
    total=w.p.locator('[aria-label="全文上下文"] .count')
    w.p.wait_for_function("()=>document.querySelector('[aria-label=全文上下文] .count')?.textContent.replaceAll(',','')==='400000'",timeout=240000)
    if w.p.locator('button[data-do=follow]').first.inner_text().strip()=='跟随最新':w.act('follow')
    pos=200042;w.menu('编辑','jump');w.p.locator('#goNum').fill(str(pos));w.act('submit')
    cell=w.row(pos,'full').locator('td').last;cell.wait_for(timeout=30000);cell.click()
    sample=cell.text_content()[:10]
    if not sample:raise AssertionError('history row has empty text')
    bounds=cell.evaluate("""(td,t)=>{const n=td.firstChild;const r=document.createRange();r.setStart(n,0);r.setEnd(n,t.length);const b=r.getBoundingClientRect();return [b.left+.3,b.right-.3,b.top+b.height/2]}""",sample)
    left,right,y=bounds;w.p.mouse.move(left,y);w.p.mouse.down();w.p.mouse.move(right,y,steps=12);w.p.mouse.up()
    def verify(stage):
        observed=w.p.evaluate('getSelection().toString()')
        if observed!=sample:
            metrics=w.p.locator('[data-scroll=full]').evaluate("""el=>{
                const rr=[...el.querySelectorAll('tr[data-idx]')],s=getSelection();
                return {first:rr.at(0)?.dataset.idx,last:rr.at(-1)?.dataset.idx,scrollTop:el.scrollTop,
                        selected:rr.filter(r=>r.getAttribute('aria-selected')==='true').map(r=>r.dataset.idx),
                        selectionType:s.type,follow:document.querySelector('button[data-do=follow]')?.textContent};
            }""")
            raise AssertionError(f'{stage}: selected {observed!r}, expected {sample!r}; viewport={metrics}')
    verify('before stream')
    # Use the same stream generator as the CAP cases, at a real wall-clock rate.
    with path.open('ab') as destination:
        proc=subprocess.Popen([sys.executable,HERE/'fixtures.py','stream','--rows','60000','--rate','1000'],stdout=destination)
        try:
            w.p.wait_for_function("()=>Number(document.querySelector('[aria-label=全文上下文] .count').textContent.replaceAll(',',''))>400500",timeout=30000)
            verify('after first 500 appended rows')
            w.p.keyboard.press('Control+c');require(w.p.evaluate('navigator.clipboard.readText()'),sample)
            sc=w.p.locator('[data-scroll=full]');sc.evaluate("el=>el.scrollBy(0,48)")
            w.p.wait_for_timeout(200);verify('after scrolling two lines')
            proc.wait(timeout=75);require(proc.returncode,0)
            w.p.wait_for_function("()=>document.querySelector('[aria-label=全文上下文] .count').textContent.replaceAll(',','')==='460000'",timeout=60000)
            selected=w.row(pos,'full')
            if not selected.count():
                visible=w.p.locator('tr[data-pane=full]').evaluate_all("rr=>[rr[0]?.dataset.idx,rr.at(-1)?.dataset.idx]")
                raise AssertionError(f'after 60,000 appended rows: anchor {pos} absent, mounted range {visible}')
            require(selected.get_attribute('aria-selected'),'true')
            verify('after 60,000 appended rows')
            w.act('follow');w.row(459999,'full').wait_for(timeout=15000)
            require(w.row(459999,'full').locator('td').last.text_content(),'seq=00059999')
        finally:
            if proc.poll() is None:proc.terminate();proc.wait()
    return {'statedRate':1000,'newRows':60000,'finalRow':459999,'anchor':pos,'clipboard':sample}


def filter_enable(w):
    w.load();w.condition('timeout');w.condition('Net',index=1,field='tag');w.ids([0])
    w.p.locator('[data-filter="1:on"]').uncheck();w.ids([0,1])
    w.p.locator('[data-filter="1:on"]').check();w.ids([0])
    w.p.locator('[data-filter="0:on"]').uncheck();w.ids([0,3])
    w.p.locator('[data-filter="0:on"]').check();w.ids([0])
    require(w.p.locator('[data-filter="0:pattern"]').input_value(),'timeout')
    return [[0],[0,1],[0],[0,3],[0]]


def selection_tool(w):
    w.load();w.row(2,'full').click();w.menu('工具','selectionTool')
    w.p.locator('#beforeLines').fill('1');w.p.locator('#afterLines').fill('2')
    query="ids=>JSON.stringify([...document.querySelectorAll('#selectionLines [data-context-id]')].map(x=>Number(x.dataset.contextId)))===JSON.stringify(ids)"
    w.p.wait_for_function(query,arg=[1,2,3,4]);w.row(0,'full').click()
    w.p.wait_for_function(query,arg=[0,1,2])
    w.act('selectionDock');w.p.wait_for_function(query,arg=[0,1,2])
    w.act('selectionTool');w.p.locator('#inspect').wait_for(state='hidden');w.ids(list(range(6)),'full')
    return {'middle':[1,2,3,4],'first':[0,1,2],'hiddenThenOriginalRows':6}


def multiple_open(w):
    paths=[w.data/'six.log',w.data/'append.log'];src=list(range(8))
    w.p.locator('#picker').set_input_files(paths);w.ids(src,'full')
    if 'append.log' not in w.row(6,'full').inner_text():raise AssertionError('missing named boundary')
    require(w.row(7,'full').locator('td').last.text_content(),'new-line');w.menu('文件','closeFile')
    w.p.wait_for_function("()=>!document.querySelector('#sourceTabs .srcTab')")
    w.load();w.row(2,'full').click();w.menu('编辑','bookmark')
    with w.p.expect_file_chooser() as choose:w.menu('文件','append')
    choose.value.set_files(paths[1]);w.ids(src,'full');w.menu('筛选','onlyBooks');w.ids([2])
    require(w.row(2).locator('td').last.text_content(),'idle')
    return {'multiSelectRows':8,'sequentialRows':8,'bookmarkAfterAppend':2}


def detached(w):
    primary=layouts(w)
    with w.p.expect_popup() as popup:w.menu('视图','detachFull')
    floating=popup.value
    r=floating.locator('tr[data-pane=full]');r.last.wait_for();require(r.count(),6)
    floating.locator('tr[data-idx="4"]').click()
    floating.keyboard.press('Control+b');w.ids([2,4]);w.menu('筛选','onlyBooks');w.ids([4])
    floating.locator('[data-do=detachFull]').click();w.ids(list(range(6)),'full')
    return {'main':primary,'floatingRows':6,'bookmarkedFromChild':4,'returned':True}


def two_profiles(browser,args,temp,data):
    observations=[]
    for key,expected,change in [('A','12','14'),('B','12','13'),('A','14',None),('B','13',None)]:
        with host(args,temp,'settings'+key) as url:
            w=Window(browser,url,data)
            try:
                w.load();w.menu('视图','settings');require(w.p.locator('#pSize').input_value(),expected)
                if change:
                    w.p.locator('#pSize').select_option(change);w.act('submit');w.p.locator('#dlg').wait_for(state='hidden')
                observations.append({'profile':key,'sizeOnOpen':expected,'saved':change})
            finally:w.ctx.close()
    return observations


def rapidly_filter(w):
    w.load('400k.log',400000)
    old='message  12345';new='message  54322'
    with (w.data/'400k.log').open('rb') as src:
        matches=[i for i,line in enumerate(src) if new.encode() in line]
    require(len(matches),4)
    # Delay delivery of the first real filter response to create repeatable overlap.
    w.p.evaluate("""old=>{
        window.filterEvents=[];const base=window.logbatRequest;
        window.logbatRequest=async(...args)=>{
            const obj=args[1]?.body;let content;try{content=JSON.parse(obj)}catch{}
            const pattern=content?.rules?.[0]?.pattern;
            if(content?.op==='filter')window.filterEvents.push({phase:'start',pattern,t:performance.now()});
            const r=await base(...args);
            if(content?.op==='filter'&&pattern===old)await new Promise(done=>setTimeout(done,650));
            if(content?.op==='filter')window.filterEvents.push({phase:'release',pattern,t:performance.now()});
            return r;
        }
    }""",old)
    w.condition(old);w.p.wait_for_function("()=>filterEvents.some(e=>e.phase==='start')")
    ticks=[];field=w.p.locator('[data-filter="0:pattern"]')
    for i in range(1,len(new)+1):
        field.fill(new[:i]);ticks.append(w.p.evaluate('performance.now()'))
    w.ids(matches);finished=w.p.evaluate('performance.now()')
    w.p.wait_for_timeout(250);w.ids(matches)
    w.menu('编辑','find');w.p.locator('#findQ').fill(old);w.p.locator('#findScope').select_option('full');w.act('submit')
    w.p.locator('tr[data-pane=full][data-idx="12345"][aria-selected=true]').wait_for()
    w.ids(matches)
    return {'delayedFirstReplyMs':650,'lastInputToVerifiedRowsMs':round(finished-ticks[-1],2),
            'inputTimestampsMs':ticks,'requests':w.p.evaluate('filterEvents'),'rows':matches,'fullFind':12345}


def open_usb(w):
    w.menu('采集','capture');w.p.locator('#liveSerial').select_option('fixture-01')
    w.p.locator('#livePackage').select_option('');w.p.locator('[data-capture=start]').click()
    w.p.wait_for_function("""()=>document.querySelector('tr[data-pane=full][data-idx="0"] td:last-child')?.textContent==="FIRST" """)


def process_modes(w):
    open_usb(w);observed=[]
    for display in ['raw','columns']:
        for mode in ['off','name','background']:
            w.menu('视图','columns')
            select=w.p.locator('#colMode')
            if display=='raw':select.select_option('raw')
            else:
                normal=next(val for val in select.locator('option').evaluate_all('opts=>opts.map(o=>o.value)') if val!='raw')
                select.select_option(normal)
            w.p.locator('#colProcess').select_option(mode);w.act('submit')
            badge=w.row(0,'full').locator('.processBadge');w.row(0,'full').wait_for()
            if mode=='off':badge.wait_for(state='detached')
            else:
                badge.wait_for();require(badge.text_content(),'com.example.audit')
                if '101' not in badge.get_attribute('title'):raise AssertionError('missing PID tooltip')
                require('colored' in badge.get_attribute('class'),mode=='background')
            observed.append([display,mode])
    w.menu('采集','stop');w.p.locator('[data-capture=dismiss]').click()
    w.load('six.log',6);require(w.row(0,'full').locator('.processBadge').count(),0)
    return {'combinations':observed,'sourceRow':0,'pid':101,'offlineBadgeCount':0}


def file_and_usb_controls(w):
    reload_file(w);open_usb(w)
    w.menu('采集','stop');w.p.locator('[data-capture=restart]').click()
    w.p.locator('[data-capture=dismiss]').click();w.row(1,'full').wait_for()
    require(w.row(1,'full').locator('td').last.text_content(),'FIRST')
    w.menu('采集','stop')
    return {'reloadedFileRows':['new','last'],'captureRowsAfterRestart':2}


def legacy_inline(w):
    w.load()
    for expr, ids in [('timeout|-ignore',[0]),('timeout|panic',[0,1,3])]:
        w.menu('筛选','legacy');w.p.locator('#legacy').fill(expr);w.act('submit');w.ids(ids)
    w.condition('timeout');w.condition('ignore',1,exclude=True);w.ids([0])
    return [[0],[0,1,3],[0]]


def presets(w):
    w.load();w.condition('timeout');w.ids([0,1])
    w.menu('筛选','savePreset');w.p.locator('#presetName').fill('test-timeout');w.act('submit')
    w.condition('idle');w.ids([2]);w.act('preset:0');w.ids([0,1]);return 'saved timeout → idle → restored rows [0,1]'


def custom(w):
    w.load('custom.log',2);w.menu('工具','format');w.p.locator('#parseType').select_option('custom')
    w.act('submit');w.p.locator('#quickLevel').select_option('W');w.ids([1])
    require(w.row(1).locator('td').last.text_content(),'second')
    return {'sourceRows':2,'minimumW':[1],'second':'second'}


def import_xml(w):
    xml=ROOT/'crates/logbat-session/tests/fixtures/lognote_1_2_recents.xml';digest=sha(xml)
    w.load()
    with w.p.expect_file_chooser() as picker:w.menu('文件','importRecent')
    picker.value.set_files(xml)
    w.p.locator('#confirmLink').check();w.act('submit')
    w.p.locator('#dlgTitle:has-text("导入结果")').wait_for();w.act('close');w.ids([0,1,2])
    w.menu('筛选','onlyBooks');w.ids([2])
    require(w.row(2).locator('td').last.text_content(),'idle')
    require(sha(xml),digest)
    return {'xmlSha256Unchanged':digest,'combinedIds':[0,1,2],'bookmark':[2]}


def clipboard_multi(w):
    w.load();w.menu('视图','columns');w.p.locator('#colMode').select_option('raw');w.act('submit')
    w.row(0,'full').click();w.row(3,'full').click(modifiers=['Control'])
    w.menu('编辑','copy');text=w.p.evaluate('navigator.clipboard.readText()')
    src=(w.data/'six.log').read_bytes().splitlines()
    expected=b'\n'.join([src[0],src[3]]).decode()
    require(text.replace('\r\n','\n'),expected)
    return {'sourceRows':[0,3],'characters':len(text)}


def shortcuts(w):
    w.load();w.row(2,'full').click();w.p.keyboard.press('Control+b')
    w.menu('筛选','onlyBooks');w.ids([2])
    w.p.keyboard.press('Control+f');w.p.locator('#findQ').fill('panic');w.p.locator('#findScope').select_option('full');w.act('submit')
    w.p.locator('tr[data-pane=full][data-idx="3"][aria-selected=true]').wait_for()
    w.p.keyboard.press('Control+g');w.p.locator('#goNum').fill('1');w.act('submit')
    w.p.locator('tr[data-pane=full][data-idx="1"][aria-selected=true]').wait_for()
    return ['Ctrl+B','Ctrl+F','Ctrl+G']


def small_window(w):
    w.p.set_viewport_size({'width':800,'height':560});w.load();w.menu('视图','settings')
    prior=w.p.locator('#pSize').input_value();w.p.locator('#pSize').select_option('14')
    w.p.keyboard.press('Escape');w.menu('视图','settings');require(w.p.locator('#pSize').input_value(),prior)
    w.p.locator('#pSize').select_option('14');w.act('submit')
    require(w.p.evaluate("document.body.style.getPropertyValue('--log')"),'14px')
    return {'viewport':[800,560],'before':prior,'after':'14px'}


@contextmanager
def host(args,temp,case):
    server=subprocess.Popen([sys.executable,ROOT/'client/serve.py','--bridge',args.bridge.resolve(),
        '--capture-dir',temp/(case+'-captures'),'--profile-dir',temp/(case+'-profile')],
        stdout=subprocess.PIPE,text=True,env={**os.environ,'PATH':str(temp)+os.pathsep+os.environ['PATH']},start_new_session=True)
    try:
        url=server.stdout.readline().strip()
        if not url.startswith('http://127.0.0.1:'):raise RuntimeError('local host failed to start')
        yield url
    finally:
        if server.poll() is None:
            os.killpg(server.pid,signal.SIGINT)
            try:server.wait(timeout=10)
            except subprocess.TimeoutExpired:os.killpg(server.pid,signal.SIGKILL);server.wait()


def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--bridge',required=True,type=Path);ap.add_argument('--output',required=True,type=Path)
    ap.add_argument('--only',nargs='+',help='limit to selected scenario IDs');ap.add_argument('--chromium',default='chromium');ap.add_argument('--large',action='store_true');args=ap.parse_args()
    with tempfile.TemporaryDirectory(prefix='logbat-browser-checks-') as d:
        temp=Path(d);data=temp/'data';run([sys.executable,HERE/'fixtures.py','prepare',data]+(['--large'] if args.large else []))
        adb_fixture(temp)
        with (HERE/'runs.csv').open(encoding='utf-8-sig',newline='') as f:
            results={r['编号']:{'status':'not_run','definition':r['定义文件']} for r in csv.DictReader(f)}
        cases=[('E2E-01',daily,'pass'),('E2E-02',usb,'pass'),('UI-01',navigation,'pass'),('UI-02',detached,'partial'),('FLT-08',color_find,'partial'),('FLT-10',error_filter,'pass'),
            ('FILE-02',empty_then_open,'pass'),('FMT-01',format_roundtrip,'partial'),('NAV-03',find_filtered,'pass'),
            ('NAV-05',invalid_jump,'partial'),('OUT-01',fmt_export,'pass'),('UI-03',long_detail,'pass'),('UI-08',rtl,'partial'),
            ('FLT-02',legacy_inline,'pass'),('FLT-09',presets,'partial'),('FMT-06',custom,'partial'),
            ('CFG-02',import_xml,'partial'),('OUT-02',clipboard_multi,'partial'),('UI-04',clipboard_multi,'partial'),
            ('FILE-03',multiple_open,'partial'),('UI-05',selection_tool,'partial'),('FILE-04',reload_file,'pass'),('FILE-06',native_filename,'partial'),('NAV-02',bulk_bookmarks,'pass'),('UI-11',help_screen,'partial'),
            ('UI-10',process_modes,'partial'),('UI-07',file_and_usb_controls,'partial'),('FLT-11',filter_enable,'partial'),('UI-06',shortcuts,'partial'),('UI-09',small_window,'partial'),('PERF-04',long_detail,'partial')]
        if args.large:cases += [('PERF-01',memory_rows,'partial'),('PERF-02',scrolling,'partial'),('E2E-03',live_history,'partial'),('PERF-05',rapidly_filter,'partial')]
        with sync_playwright() as pw:
            browser=pw.chromium.launch(executable_path=args.chromium,args=['--no-sandbox','--disable-dev-shm-usage'])
            if not args.only or 'CFG-01' in args.only:
                try:results['CFG-01']={'status':'partial','observed':restarted_views(browser,args,temp,data)}
                except Exception as e:results['CFG-01']={'status':'failed_check','error':str(e)[:1400]}
                print('CFG-01',results['CFG-01'],flush=True)
            if not args.only or 'CFG-05' in args.only:
                try:results['CFG-05']={'status':'partial','observed':two_profiles(browser,args,temp,data)}
                except Exception as e:results['CFG-05']={'status':'failed_check','error':str(e)[:1400]}
                print('CFG-05',results['CFG-05'],flush=True)
            for case,func,ok in cases:
                if args.only and case not in args.only:continue
                with host(args,temp,case) as url:
                    w=Window(browser,url,data)
                    try:
                        observed=func(w)
                        if w.errors:raise AssertionError(str(w.errors))
                        results[case]={'status':ok,'observed':observed,'operations':{f'{k} HTTP {v}':n for (k,v),n in sorted(w.network.items())}}
                    except Exception as e:results[case]={'status':'failed_check','error':str(e)[:1400],'pageErrors':w.errors}
                    finally:w.ctx.close()
                print(case,results[case],flush=True)
            browser.close()
        args.output.write_text(json.dumps({'scope':'Linux headless Chromium through client/serve.py; observed DOM and downloaded or clipboard text. Not macOS/Windows physical input timings.',
            'system':platform.platform(),'bridge_sha256':sha(args.bridge),'scenarios':results},ensure_ascii=False,indent=2)+'\n')
    return 1 if any(r['status']=='failed_check' for r in results.values()) else 0

if __name__=='__main__':
    sys.exit(main())
