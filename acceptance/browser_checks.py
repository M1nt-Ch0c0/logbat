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
    w.p.locator('#welcome').wait_for()
    require(w.p.locator('.controlDeck').is_visible(),False)
    w.load()
    w.ids(list(range(6)))
    require(w.network[('page',200)],1)
    full=w.p.locator('[data-scroll=full]').element_handle()
    w.condition('timeout');w.ids([0,1])
    w.row(1).locator('.match').wait_for()
    w.row(1,'full').locator('.match').wait_for()
    require(full.evaluate('el=>el.isConnected'),True)
    w.row(1).click();w.act('locate')
    w.p.locator('tr[data-pane="full"][data-idx="1"][aria-selected="true"]').wait_for();w.ids(list(range(6)),'full')
    require(w.network[('page',200)],2)
    w.ids([0,1])
    w.p.keyboard.press('Control+f')
    w.p.locator('#findQ').fill('timeout')
    for key,row in [('Enter',0),('Enter',1),('Shift+Enter',0)]:
        w.p.keyboard.press(key)
        w.p.locator(f'tr[data-pane=full][data-idx="{row}"][aria-selected=true]').wait_for()
    w.p.keyboard.press('Escape')
    w.p.locator('#dlg').wait_for(state='hidden')
    require(w.p.evaluate('document.activeElement.dataset.scroll'),'full')
    w.menu('文件','closeFile')
    w.p.locator('#recentFiles [data-do="reopen:0"]').click()
    w.ids([0,1])
    return '原行 1，前后为 0 与 2。查找、关闭和重新打开后保留筛选。'


def layouts(w):
    w.load();w.condition('idle');w.ids([2]);w.menu('视图','rotate');w.menu('视图','swapPanes')
    require(w.p.locator('.pane').first.get_attribute('aria-label'),'全文上下文');w.ids([2])
    w.act('filtered');require(w.p.locator('tr[data-pane="full"]').count(),0)
    w.act('both');w.ids(list(range(6)),'full');w.ids([2]);return 'rotated, swapped, hidden and restored'


def preview_regex(w):
    w.load()
    w.condition('timeout')
    w.ids([0,1])
    w.menu('工具','regex')
    expr=w.p.locator('#regexExpr')
    expr.fill('(?<=code)42')
    w.act('testRegex')
    w.p.locator('#dlgError').wait_for()
    expr.fill('code[0-9]+')
    w.act('testRegex')
    w.p.locator('#rxResult .count').wait_for()
    require(w.p.locator('#rxResult .count').inner_text(),'1')
    require(w.p.locator('#dlgError').count(),0)
    w.ids([0,1])
    w.act('useRegex')
    w.ids([3])
    w.menu('着色','newColor')
    w.p.locator('#colorPattern').fill('timeout')
    w.act('colorPreview')
    w.p.locator('#colorPreview .count').wait_for()
    require(w.p.locator('#colorPreview .count').inner_text(),'2')
    w.p.keyboard.press('Escape')
    w.ids([3])
    require(w.export(),b'panic code42\n')
    return {'regexHits':[3],'colorPreview':2,'exportAfterPreview':[3]}


def invalid_after_slow_filter(w):
    # A success delayed in transit still changes the scope used by Rust for
    # export. The last successful filter must be shown even if the next fails.
    w.p.evaluate("""()=>{
        const request=window.logbatRequest;
        window.logbatRequest=async(...args)=>{
            const reply=await request(...args);
            const obj=JSON.parse(args[1].body);
            if(obj.op==='filter' && obj.rules[0]?.pattern==='idle')
                await new Promise(resolve=>window.releaseFilter=resolve);
            return reply;
        };
    }""")
    w.condition('idle',regex=True)
    w.p.wait_for_function("()=>!!window.releaseFilter")
    w.condition('[',regex=True)
    w.p.evaluate('window.releaseFilter()')
    w.p.locator('#quickStatus.error').wait_for()
    w.ids([2])
    require(w.export(),b'idle\n')
    return [2]


def error_filter(w):
    w.load();w.condition('timeout',regex=True);w.ids([0,1]);w.condition('[',regex=True);w.p.locator('#quickStatus.error').wait_for();w.ids([0,1])
    w.condition(r'alpha\|beta',regex=True);w.ids([4]);w.condition('panic',regex=True);w.ids([3])
    return [[0,1],[4],[3],invalid_after_slow_filter(w)]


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
    w.menu('工具','format')
    w.p.locator('#fmtSample tbody td').first.wait_for()
    sample='11-06 00:26:53.329  1159  1159 I libpq_sec: '+('x'*400)
    w.p.locator('#fmtInput').fill(sample)
    w.act('formatPreview')
    w.p.locator('#fmtSample tbody td').first.wait_for()
    require(w.p.locator('#fmtSample tbody td').all_text_contents()[:4],['11-06','00:26:53.329','1159','1159'])
    require(w.p.locator('#fmtSample').evaluate('''box=>[...box.querySelectorAll('th, td:not(:last-child)')].every(c=>c.scrollWidth<=c.clientWidth && getComputedStyle(c).whiteSpace!=='normal')'''),True)
    w.p.keyboard.press('Escape')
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
    w.p.locator('#livePackage').select_option('com.example.audit')
    w.p.locator('.captureSettings summary').click()
    w.p.locator('#livePart').fill('2')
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
    def saved(response):
        if not response.url.endswith('/api'):return False
        data=response.request.post_data_json
        return data.get('op')=='prefsSet' and data.get('key')=='prefs' and data['value']['compact']
    with w.p.expect_response(saved):w.act('compact')
    w.p.reload();w.p.locator('body.dark.compact').wait_for()
    require(w.p.locator('#compact').get_attribute('aria-pressed'),'true')
    w.act('settings');require(w.p.locator('#pDensity').input_value(),'compact')
    require(w.p.locator('#pSize').input_value(),'14')
    w.p.locator('#pDensity').select_option('normal');w.act('submit')
    require(w.p.locator('#compact').get_attribute('aria-pressed'),'false')
    return 'dark + 14px + compact retained across reload, standard restored from settings'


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
    def visible_rows():
        require(w.row(docrow,'full').get_attribute('aria-selected'),'true')
        rows=w.p.locator('[data-scroll=full]').evaluate('''el=>{
            const top=el.querySelector('th').getBoundingClientRect().bottom;
            const bottom=el.getBoundingClientRect().top+el.clientHeight;
            return [...el.querySelectorAll('tr[data-idx]')].filter(row=>{
                const rect=row.getBoundingClientRect();
                return rect.top>=top && rect.bottom<=bottom;
            }).map(row=>Number(row.dataset.idx));
        }''')
        require(docrow in rows,True)
        return len(rows)
    standard=visible_rows();w.act('compact');compact=visible_rows()
    if compact<=standard:raise AssertionError('compact mode did not fit more rows')
    w.act('compact');require(visible_rows(),standard)
    return {'fileRows':n,'firstVisibleMs':round(first*1000,2),'jumpMs':ms,'renderedRows':count,
            'standardRows':standard,'compactRows':compact}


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
    w.menu('文件','closeFile');w.p.locator('#welcome').wait_for()
    return {'before':['old'],'after':['new','last'],'tabs':1,'sameFile':reload_review(w)}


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
    require(w.network[('bookmark',200)],2)
    require(w.export('full','source'),(w.data/'six.log').read_bytes())
    result={'marked':[0,3],'remaining':[],'identicalExport':True}
    if (w.data/'400k.log').exists():
        w.menu('文件','closeFile');w.p.locator('#welcome').wait_for()
        result['large']=large_bookmarks(w)
    return result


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
    with path.open('rb') as src:
        sample=next(line for i,line in enumerate(src) if i==pos).rstrip(b'\r\n').decode('utf-8','replace')
    # Dragging across part of the body selects the original record in full.
    box=cell.bounding_box()
    w.p.mouse.move(box['x']+8,box['y']+10);w.p.mouse.down()
    w.p.mouse.move(box['x']+42,box['y']+10,steps=6);w.p.mouse.up()
    def verify(stage):
        observed=w.p.locator('tr[data-pane=full][aria-selected=true]').evaluate_all("rows=>rows.map(r=>Number(r.dataset.idx))")
        if observed!=[pos]:raise AssertionError(f'{stage}: selected {observed!r}, expected {[pos]}')
        require(w.p.evaluate('getSelection().toString()'),'')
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
    require(w.p.locator('.joinRule').inner_text(),'且')
    w.p.locator('[data-filter="1:on"]').uncheck();w.ids([0,1])
    w.p.wait_for_function("""()=>{
        const row=document.querySelectorAll('.conditionRow')[1];
        return getComputedStyle(row.querySelector('.expression')).opacity<1 &&
          getComputedStyle(row.querySelector('.expr')).textDecorationLine==='none';
    }""")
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


def row_interactions(w):
    lines=[f'01-02 10:00:00.000  101  11 I Net   : {"odd" if i%2 else "even"} {i}' for i in range(360)]
    lines[3]+=' 长消息'*40
    lines[34]+='x'*5000
    (w.data/'rows.log').write_text('\n'.join(lines),encoding='utf-8')
    w.load('rows.log',len(lines))
    sc=w.p.locator('[data-scroll=full]')
    def copy(ids):
        require(w.p.evaluate('getSelection().toString()'),'')
        w.p.keyboard.press('Control+c')
        w.p.wait_for_function("async text=>(await navigator.clipboard.readText()).replaceAll('\\r','')===text",
                              arg='\n'.join(lines[i] for i in ids))
    def point(i):
        box=w.row(i,'full').locator('td').last.bounding_box()
        return box['x']+12,box['y']+10
    if not sc.evaluate('el=>el.scrollWidth>el.clientWidth'):raise AssertionError('missing horizontal scroll range')
    sc.evaluate('el=>el.scrollLeft=100')
    require(sc.evaluate('el=>el.scrollLeft'),100)
    w.act('wrap')
    require(sc.evaluate('el=>el.scrollWidth===el.clientWidth'),True)
    require(w.row(3,'full').evaluate('row=>row.clientHeight>row.previousElementSibling.clientHeight'),True)
    w.p.mouse.move(*point(1));w.p.mouse.down();w.p.mouse.move(*point(4),steps=6);w.p.mouse.up()
    copy(range(1,5))
    w.row(2,'full').click(modifiers=['Shift']);copy([1,2])
    w.row(5,'full').click(modifiers=['Control']);copy([1,2,5])
    w.row(2,'full').click(modifiers=['Control']);copy([1,5])
    w.row(1,'full').click()
    w.p.keyboard.press('Shift+ArrowDown');copy([1,2])
    w.act('compact')
    sc.evaluate('el=>el.scrollTop=el.scrollHeight')
    w.row(359,'full').locator('td.nm').click(modifiers=['Shift'])
    copy(range(1,360))
    w.condition('odd')
    w.p.wait_for_function("()=>document.querySelector('[data-pane=filtered]')?.dataset.idx==='1'")
    w.row(1).click();w.row(5).click(modifiers=['Shift']);copy([1,3,5])
    w.act('wrap');copy([1,3,5])
    return {'drag':[1,4],'shiftShrink':[1,2],'ctrlToggle':[1,5],'crossPageLines':359,'filtered':[1,3,5]}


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


def live_tail(w):
    # Over MAX_SCROLL_HEIGHT with either density. Long and short batches
    # should change only the scrollable extent, never the message origin.
    path=w.data/'follow-burst.log'
    def append(count,wide=False):
        tag,body=('LongDeviceNetworkServiceTagName','x'*700) if wide else ('Net','ok')
        with path.open('ab') as f:
            f.write((f'01-02 10:00:00.000  101  11 I {tag} : {body}\n').encode()*count)
    p=w.p
    def at_end(count):
        p.wait_for_function("""count=>{
            const sc=document.querySelector('[data-scroll=full]');
            const row=sc?.querySelector('tr[data-idx="'+(count-1)+'"]');
            return row && Math.abs(sc.scrollHeight-sc.scrollTop-sc.clientHeight)<=1 &&
                Math.abs(row.getBoundingClientRect().bottom-sc.getBoundingClientRect().top-sc.clientHeight)<=2;
        }""",arg=count,timeout=45000)
    n=455417
    append(n)
    w.menu('采集','followfile')
    p.locator('#livePath').fill(str(path))
    p.locator('[data-capture=start]').click()
    at_end(n)
    w.condition('QosController',field='tag')
    p.locator('[data-scroll=filtered] .empty').wait_for()
    sc=p.locator('[data-scroll=full]')
    before=sc.locator('th:last-child').bounding_box()['x']
    p.evaluate("""()=>{
        const sc=document.querySelector('[data-scroll=full]'), fetchPage=window.logbatRequest;
        window.delayNext=true;
        window.logbatRequest=async(url,options)=>{
            const request=JSON.parse(options.body);
            const response=await fetchPage(url,options);
            if(window.delayNext && request.op==='page' && request.scope==='full'){
                window.delayNext=false;
                await new Promise(resolve=>window.finishRead=resolve);
            }
            return response;
        };
        window.badFrames=0;
        window.trackTail=()=>{
            const first=sc.querySelector('tr[data-pos]'), last=sc.querySelector('tr[data-pos]:nth-last-child(2)');
            const bottom=sc.getBoundingClientRect().top+sc.clientHeight;
            const count=Number(sc.parentElement.querySelector('.count').textContent.replaceAll(',',''));
            if(!first || !last || Number(last.dataset.pos)!==count-1 ||
                first.getBoundingClientRect().top>sc.querySelector('th').getBoundingClientRect().bottom+2 ||
                Math.abs(last.getBoundingClientRect().bottom-bottom)>2)window.badFrames++;
            window.tailFrame=requestAnimationFrame(window.trackTail);
        };
        window.trackTail();
    }""")
    append(340,True)
    p.wait_for_function('()=>!!window.finishRead')
    # A new captureStatus arrives during the outstanding page read.
    append(380)
    with p.expect_response(lambda r:r.url.endswith('/api') and r.request.post_data_json.get('op')=='captureStatus'):
        pass
    require(w.row(n-1,'full').count(),1)
    p.evaluate("window.finishRead()")
    n+=720
    at_end(n)
    append(230,True)
    n+=230
    at_end(n)
    require(sc.locator('th:last-child').bounding_box()['x'],before)
    require(p.evaluate('()=>{cancelAnimationFrame(window.tailFrame);return window.badFrames}'),0)
    # Pause on this page, then resume with a substantially different tail.
    w.act('follow')
    def first_visible():
        return sc.evaluate("""s=>{
            const r=s.getBoundingClientRect();
            return document.elementFromPoint(r.left+12,s.querySelector('th').getBoundingClientRect().bottom+4)
              ?.closest('[data-idx]')?.dataset.idx;
        }""")
    anchor=first_visible()
    if not anchor:raise AssertionError('missing first visible row')
    # Let a new filter see the appended rows before the next status poll.
    p.evaluate("""n=>{
        const request=window.logbatRequest;
        window.logbatRequest=async(...args)=>{
            const r=await request(...args);
            if(JSON.parse(args[1].body).op==='captureStatus' && (await r.clone().json()).total===n){
                window.logbatRequest=request;
                await new Promise(resolve=>window.releaseStatus=resolve);
            }
            return r;
        };
    }""",n+1100)
    append(1100)
    n+=1100
    p.wait_for_function("()=>!!window.releaseStatus")
    w.condition("NoSuchTag",field="tag")
    p.wait_for_function("()=>document.querySelector('[data-do=follow]').textContent.includes('1,100')")
    p.evaluate("window.releaseStatus()")
    p.wait_for_function("n=>document.querySelector('[aria-label=全文上下文] .count').textContent.replaceAll(',','')===String(n)",arg=n)
    require(first_visible(),anchor)
    require(p.locator('[data-do=follow]').inner_text().strip(),'查看新增 1,100 行')
    w.act('follow')
    at_end(n)
    sc.evaluate('s=>s.scrollTop-=4000')
    p.locator('[data-do=follow][aria-pressed=false]').wait_for()
    w.act('follow')
    at_end(n)
    w.act('compact')
    w.act('wrap')
    append(300,True)
    n+=300
    at_end(n)
    require(p.locator('[data-do=follow]').get_attribute('aria-pressed'),'true')
    return {'finalRows':n,'badFrames':0,'pausedAt':anchor,'messageX':before}


def resize_columns(w):
    p=w.p
    path=w.data/'width.log'
    path.write_text(('01-02 10:00:00.000  101  11 I NetworkService   : example '+('x'*350)+'\n')*260,encoding='utf-8')
    w.load('width.log',260)
    pane=p.locator('[data-scroll=full]')
    tag=pane.locator('.head-tag')
    grip=tag.locator('.colGrip')
    def width():
        return round(tag.bounding_box()['width'])
    def drag(delta):
        box=grip.bounding_box()
        x,y=box['x']+5,box['y']+10
        p.mouse.move(x,y)
        p.mouse.down()
        p.mouse.move(x+delta,y,steps=6)
        p.mouse.up()
    before=width()
    other=p.locator('[data-scroll=filtered] .head-tag')
    left=other.bounding_box()['width']
    w.row(5,'full').locator('td.nm').click()
    drag(87)
    require(width(),before+87)
    require(other.bounding_box()['width'],left)
    require(w.row(5,'full').get_attribute('aria-selected'),'true')
    require(pane.evaluate('s=>s.scrollWidth>s.clientWidth'),True)
    w.act('wrap')
    drag(-26)
    require(width(),before+61)
    require(pane.evaluate('s=>s.scrollWidth===s.clientWidth'),True)
    require(w.row(5,'full').get_attribute('aria-selected'),'true')
    grip.press('ArrowLeft')
    require(width(),before+53)
    p.wait_for_function("async expected=>(await window.logbatClient.api('prefsGet')).values.prefs?.widths?.['full:tag']===expected",arg=before+53)
    p.reload(wait_until='networkidle')
    w.load('width.log',260)
    require(width(),before+53)
    grip.dblclick()
    require(width(),before)
    return {'initial':before,'saved':before+53,'restored':width()}


def scroll_review(w):
    # Equal-length messages have the same wrapped height. Scrolling to 60%
    # should expose line 120, even after a different virtual page is loaded.
    w.p.set_viewport_size({'width':800,'height':560})
    lines=[f'01-02 10:00:00.000  101  11 I Net   : {i:03} ' + 'x'*600 for i in range(200)]
    (w.data/'wrapped.log').write_text('\n'.join(lines),encoding='utf-8')
    w.load('wrapped.log',len(lines))
    if w.p.locator('[data-do=wrap]').get_attribute('aria-pressed')!='true':w.act('wrap')
    sc=w.p.locator('[data-scroll=full]')
    require(sc.evaluate('el=>el.scrollWidth===el.clientWidth'),True)
    sc.evaluate('el=>el.scrollTop=el.scrollHeight*0.6')
    w.p.wait_for_function("""()=>{
        const el=document.querySelector('[data-scroll=full]'),r=el.querySelector('[data-pos="120"]');
        return r && r.getBoundingClientRect().bottom>el.querySelector('th').getBoundingClientRect().bottom
                 && r.getBoundingClientRect().top<el.getBoundingClientRect().bottom;
    }""")
    bar=w.p.locator('.splitHandle').bounding_box()
    w.p.mouse.move(bar['x']+2,bar['y']+8);w.p.mouse.down()
    w.p.mouse.move(655,bar['y']+8,steps=4);w.p.mouse.up()
    width=w.row(120,'full').locator('td').last.evaluate("""td=>{
        if(td.scrollWidth>td.clientWidth)throw Error('wrapped text was clipped');
        return td.clientWidth;
    }""")
    if width<60:raise AssertionError(f'narrow wrapped message column: {width}px')
    w.act('wrap')
    w.p.set_viewport_size({'width':1440,'height':900})
    w.p.locator('.splitHandle').dblclick()
    return {'narrowMessageWidth':width,'visibleAt60Percent':120,'columnWidths':resize_columns(w)}


def ux_review(w):
    w.load()
    key = w.p.keyboard.press
    key('Control+g')
    w.p.locator('#goNum').fill('3')
    key('Enter')
    w.p.wait_for_function("()=>document.activeElement.matches('[data-scroll=full]')")
    key('ArrowDown')
    w.p.locator('tr[data-pane=full][data-idx="4"][aria-selected=true]').wait_for()
    key('Control+f')
    w.p.locator('#findQ').fill('unsent')
    key('Control+f')
    require(w.p.locator('#findQ').input_value(),'unsent')
    w.p.locator('#findQ').fill('timeout')
    for shortcut,idx in [('Enter',0),('Enter',1),('Shift+Enter',0)]:
        key(shortcut)
        w.p.locator(f'tr[data-pane=full][data-idx="{idx}"][aria-selected=true]').wait_for()
    key('Escape')
    w.p.set_viewport_size({'width':420,'height':500})
    w.p.wait_for_function("()=>document.querySelector('.splitHandle')?.getAttribute('aria-orientation')==='horizontal'")
    w.act('addFilter');w.act('addFilter')
    key('Control+f')
    w.p.locator('#findQ').fill('nosuchline')
    key('Enter')
    w.p.locator('#dlgError').wait_for()
    visible=w.p.locator('.scroll').evaluate_all("""els=>els.map(el=>
        el.clientHeight-el.querySelector('thead').getBoundingClientRect().height)""")
    if len(visible)!=2 or min(visible)<32:raise AssertionError(f'No full rows at 420x500: {visible}')
    key('Escape')
    w.menu('视图','rotate')
    require(w.p.locator('#panels').evaluate('e=>getComputedStyle(e).flexDirection'),'row')
    require(w.p.locator('.splitHandle').get_attribute('aria-orientation'),'vertical')
    return {'jumpThenArrow':4,'findDraft':True,'narrowVisiblePixels':visible,'rotated':'row'}


def capture_review(w):
    path=w.data/'follow-tab.log'
    def append(first,end):
        with path.open('a',encoding='utf-8') as out:
            for i in range(first,end):
                print('exclude' if i==109 else f'include {i}',file=out)
    def at_tail(last):
        w.p.wait_for_function("""last=>{
            const panes=[...document.querySelectorAll('[data-scroll]')];
            return panes.length===2 && panes.every(el=>{
                const row=el.querySelector('tr[data-idx="'+last+'"]');
                return row && Math.abs(el.scrollHeight-el.scrollTop-el.clientHeight)<=1 &&
                  row.getBoundingClientRect().bottom<=el.getBoundingClientRect().top+el.clientHeight+1;
            });
        }""",arg=last,timeout=8000)
    append(0,110)
    w.menu('采集','followfile')
    w.p.locator('#livePath').fill(str(path))
    w.p.locator('[data-capture=start]').click()
    at_tail(109)
    w.row(109,'full').click()
    w.act('bookmark')
    w.row(109,'full').locator('.bookmarked').wait_for()
    w.act('follow')
    w.condition('include')
    w.p.wait_for_function("()=>document.querySelector('[aria-label=筛选结果] small').textContent.includes('109 条匹配')")
    at_tail(109)
    w.load()
    append(110,220)
    # Wait for the hidden tab to consume a capture update before switching back.
    for _ in range(4):
        with w.p.expect_response(lambda r:r.url.endswith('/api') and r.request.post_data_json.get('op')=='captureStatus') as resp:
            pass
        if resp.value.json()['total']==220:break
    else:raise AssertionError('background capture stalled')
    w.act('tab:0')
    at_tail(219)
    append(220,330)
    at_tail(329)
    w.act('wrap')
    append(330,440)
    at_tail(439)
    # Only the pane being read should pause, even with a filter and a bookmark.
    for pane,other,first in [('filtered','full',440),('full','filtered',550)]:
        sc=w.p.locator(f'[data-scroll={pane}]')
        if pane=='filtered':
            sc.hover()
            w.p.mouse.wheel(0,-1600)
        else:
            w.row(first-3,pane).click()
        follow=w.p.locator('[data-do=follow][aria-pressed=false]')
        follow.wait_for()
        if pane=='filtered':
            w.p.wait_for_function("()=>{const s=document.querySelector('[data-scroll=filtered]');return s.scrollTop+s.clientHeight<s.scrollHeight-1000}")
        anchor=sc.evaluate('el=>el.scrollTop')
        append(first,first+110)
        w.row(first+109,other).wait_for(timeout=8000)
        w.p.wait_for_function("()=>document.querySelector('[data-do=follow]').textContent.includes('110')")
        require(follow.inner_text().split(' · ')[0],'筛选' if pane=='filtered' else '全文')
        require(sc.evaluate('el=>el.scrollTop'),anchor)
        require(w.row(first+109,pane).count(),0)
        w.act('follow')
        at_tail(first+109)
    w.menu('采集','stop')
    restart=w.p.locator('[data-capture=restart]')
    restart.wait_for()
    require(restart.text_content(),'从头重新读取')
    w.p.locator('[data-capture=dismiss]').click()
    return {'backgroundTail':219,'withBookmarkTail':329,'wrappedTail':439,'independentTail':659}


def selection_review(w):
    def no_filtered_selection():
        require(w.p.locator('[data-pane=filtered][aria-selected=true]').count(),0)
        require(w.p.locator('button[data-do=locate]').is_disabled(),True)
    def copy_original(i):
        line=(w.data/'six.log').read_text().splitlines()[i]
        w.p.keyboard.press('Control+c')
        w.p.wait_for_function('async text=>(await navigator.clipboard.readText())===text',arg=line)

    w.load();w.condition('panic');w.ids([3])
    w.row(3).click();w.row(1,'full').click()
    w.p.keyboard.press('Control+b');w.ids([1,3])
    no_filtered_selection()
    require(w.p.evaluate('document.activeElement.dataset.scroll'),'full')
    w.p.keyboard.press('ArrowDown');copy_original(2)
    w.row(1).click();w.p.keyboard.press('Control+b');w.ids([3])
    no_filtered_selection()
    require(w.p.evaluate('document.activeElement.dataset.scroll'),'filtered')
    w.p.keyboard.press('ArrowDown');copy_original(3)
    w.row(5,'full').click();w.load('tags.log',4)
    w.act('tab:0');w.ids([3]);copy_original(5)
    w.row(3).click();w.menu('工具','format');w.p.locator('#parseType').select_option('plain')
    w.act('submit');w.p.locator('#dlg').wait_for(state='hidden');w.ids([3]);no_filtered_selection()
    w.row(3).click()
    with w.p.expect_file_chooser() as picker:w.menu('文件','importRecent')
    picker.value.set_files(ROOT/'crates/logbat-session/tests/fixtures/lognote_1_2_recents.xml')
    w.p.locator('#confirmLink').check();w.act('submit')
    w.p.locator('#dlgTitle:has-text("导入结果")').wait_for();w.act('close')
    no_filtered_selection()
    return {'arrowAfterBookmark':[2,3],'copyAfterTabSwitch':5,'clearedOnRemap':True}


def capture_adb_review(w):
    open_usb(w)
    w.row(0).click()
    w.act('captureStatus')
    w.p.locator('[data-capture=showProcesses]').click()
    w.p.locator('#liveProcesses summary').click()
    with w.p.expect_response(lambda r:r.url.endswith('/api') and r.request.post_data_json.get('op')=='captureStatus'):
        pass
    w.p.wait_for_timeout(100)
    require(w.p.locator('#liveProcesses').evaluate('el=>el.open'),True)
    w.p.get_by_text('切换格式会重新解析已有日志。').wait_for()
    w.p.locator('[data-capture="logcat:time"]').click()
    w.p.wait_for_function("()=>document.querySelector('#footLeft').textContent.includes('logcat -v time')")
    w.row(1,'full').wait_for()
    require(w.row(1,'full').locator('td').last.text_content(),'SECOND')
    require(w.p.locator('tr[data-pane=filtered][aria-selected=true]').count(),0)
    w.p.locator('[data-capture="logcat:threadtime"]').click()
    w.p.wait_for_function("()=>document.querySelector('#footLeft').textContent.includes('Android threadtime')")
    w.row(2,'full').wait_for()
    require(w.row(2,'full').locator('td').last.text_content(),'FIRST')
    w.p.locator('[data-capture=stop]').click()
    w.p.locator('[data-capture=restart]').wait_for()
    w.p.locator('[data-capture=dismiss]').click()
    return {'processListRetained':True,'formats':['threadtime','time','threadtime']}


def reload_review(w):
    w.load();w.condition('timeout');w.ids([0,1])
    w.row(3,'full').click();w.menu('编辑','bookmark');w.ids([0,1,3])
    with w.p.expect_file_chooser() as choose:w.menu('文件','open')
    choose.value.set_files(w.data/'six.log')
    w.p.locator('[data-do="tab:1"]').wait_for();w.ids([0,1,3])
    w.row(3,'full').click();w.menu('编辑','bookmark');w.ids([0,1])
    w.condition('idle');w.ids([2])
    w.act('tab:0');w.ids([0,1,3])
    prior=w.row(0,'full').element_handle()
    with w.p.expect_file_chooser() as change:w.menu('文件','reload')
    change.value.set_files(w.data/'six.log')
    prior.wait_for_element_state('hidden')
    w.ids([0,1,3])
    require(w.p.locator('[data-filter="0:pattern"]').input_value(),'timeout')
    require(w.row(3,'full').get_attribute('aria-selected'),'true')
    w.menu('筛选','onlyBooks');w.ids([3])
    w.act('tab:1');w.ids([2])
    return {'reloaded':[0,1,3],'bookmark':3,'secondTab':[2]}


def large_bookmarks(w):
    n=180_000
    path=w.data/'large-bookmarks.log'
    path.write_bytes(b'text\n'*n)
    w.load(path.name,n)
    def check_count(expected):
        w.p.wait_for_function("""n=>Number(document.querySelector('[aria-label=筛选结果] .count')
            .textContent.replaceAll(',',''))===n""",arg=expected,timeout=20000)
    w.act('onlyBooks');check_count(0)
    w.row(0,'full').click()
    w.p.locator('[data-scroll=full]').evaluate('el=>el.scrollTop=el.scrollHeight')
    w.row(n-1,'full').click(modifiers=['Shift'])
    # Reject just the second batch before it reaches the host. Keep all other
    # operations real so a reload checks both the bridge and the saved profile.
    w.p.evaluate("""()=>{
        const send=window.logbatRequest;
        window.batches=[];window.profiles=[];
        window.logbatRequest=async(...args)=>{
            if(args[0]!=='/api')return send(...args);
            const body=args[1].body,req=JSON.parse(body);
            if(req.op==='bookmark'){
                batches.push({size:req.ids?.length||1,bytes:new TextEncoder().encode(body).length});
                if(batches.length===2)
                    return new Response(JSON.stringify({ok:false,error:'second batch failed'}),{status:422});
            }
            const response=await send(...args);
            if(req.op==='prefsSet'&&req.key.startsWith('file.')&&response.ok)
                profiles.push(new TextEncoder().encode(body).length);
            return response;
        };
    }""")
    w.p.keyboard.press('Control+b')
    w.p.wait_for_function("()=>document.querySelector('#toast').innerText.includes('second batch failed')",timeout=20000)
    check_count(32768)
    w.p.keyboard.press('Control+b');check_count(n)
    w.p.wait_for_function('()=>profiles.length===2',timeout=20000)
    batches,profiles=w.p.evaluate('[batches,profiles]')
    require([b['size'] for b in batches[2:]],[32768]*5+[16160])
    largest=max(profiles+[b['bytes'] for b in batches])
    if largest>1024*1024:raise AssertionError('oversized request')
    w.p.reload(wait_until='networkidle');w.load(path.name,n)
    w.act('onlyBooks');check_count(n);w.row(0).wait_for()
    return {'partial':32768,'retriedBatches':len(batches)-2,'restored':n,
            'maxRequestBytes':largest,'savedBytes':profiles[-1]}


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
            # Let the host finish open captures before shutting down its Rust child.
            server.send_signal(signal.SIGINT)
            try:server.wait(timeout=10)
            except subprocess.TimeoutExpired:os.killpg(server.pid,signal.SIGKILL);server.wait()


def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--bridge',required=True,type=Path);ap.add_argument('--output',required=True,type=Path)
    ap.add_argument('--only',nargs='+',help='limit to selected scenario IDs');ap.add_argument('--chromium',default=shutil.which('chromium'));ap.add_argument('--large',action='store_true');args=ap.parse_args()
    with tempfile.TemporaryDirectory(prefix='logbat-browser-checks-') as d:
        temp=Path(d);data=temp/'data';run([sys.executable,HERE/'fixtures.py','prepare',data]+(['--large'] if args.large else []))
        adb_fixture(temp)
        with (HERE/'runs.csv').open(encoding='utf-8-sig',newline='') as f:
            results={r['编号']:{'status':'not_run','definition':r['定义文件']} for r in csv.DictReader(f)}
        cases=[('E2E-01',daily,'pass'),('E2E-02',usb,'pass'),('UI-01',navigation,'pass'),('UI-02',detached,'partial'),('FLT-07',preview_regex,'partial'),('FLT-08',color_find,'partial'),('FLT-10',error_filter,'pass'),
            ('FILE-02',empty_then_open,'pass'),('FMT-01',format_roundtrip,'partial'),('NAV-03',find_filtered,'pass'),
            ('NAV-04',ux_review,'partial'),('NAV-05',invalid_jump,'partial'),('OUT-01',fmt_export,'pass'),('UI-03',long_detail,'pass'),('UI-08',rtl,'partial'),
            ('FLT-02',legacy_inline,'pass'),('FLT-09',presets,'partial'),('FMT-06',custom,'partial'),
            ('CFG-02',import_xml,'partial'),('OUT-02',clipboard_multi,'partial'),('UI-04',row_interactions,'partial'),
            ('FILE-03',multiple_open,'partial'),('UI-05',selection_tool,'partial'),('FILE-04',reload_file,'pass'),('FILE-06',native_filename,'partial'),('NAV-01',selection_review,'partial'),('NAV-02',bulk_bookmarks,'pass'),('UI-11',help_screen,'partial'),
            ('UI-10',process_modes,'partial'),('UI-07',file_and_usb_controls,'partial'),('FLT-11',filter_enable,'partial'),('UI-06',shortcuts,'partial'),('ADB-08',capture_adb_review,'partial'),('LIVE-06',capture_review,'partial'),('PERF-03',live_tail,'partial'),('UI-12',scroll_review,'partial'),('UI-09',small_window,'partial'),('PERF-04',long_detail,'partial')]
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
