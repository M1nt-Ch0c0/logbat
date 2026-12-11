"""Exercise the live local HTTP host, Rust bridge, and optionally Chromium."""
import argparse
import csv
import json
import os
from pathlib import Path
import platform
import signal
import subprocess
import sys
import tempfile
import time
from urllib.error import HTTPError
from urllib.parse import quote, urlsplit, parse_qs
from urllib.request import Request, urlopen

from fixtures import record
from run import HERE, ROOT, run, sha


def require(got, expected):
    if got != expected:
        raise AssertionError(f"expected {str(expected)[:400]}, observed {str(got)[:400]}")


def rule(value, field='msg', **flags):
    return {'field':field,'pattern':value,**flags}


class Client:
    def __init__(self,url,data):
        parts=urlsplit(url)
        self.url=f'{parts.scheme}://{parts.netloc}'
        self.token=parse_qs(parts.fragment).get('token',[''])[0]
        self.data=data
        self.sessions=[]

    def request(self,path,data=None,headers=None):
        req=Request(self.url+path,data=data,headers={'Origin':self.url,'X-Logbat-Token':self.token,**(headers or {})})
        try:
            with urlopen(req,timeout=180) as f:
                return f.read()
        except HTTPError as e:
            raise ValueError(f"{e.code}: {e.read().decode(errors='replace')}") from e

    def api(self,op,**kwargs):
        result=json.loads(self.request('/api',json.dumps({'op':op,**kwargs}).encode(),
                          {'Content-Type':'application/json'}))
        require(result.get('ok'),True)
        if op in ('open','captureOpen'):
            self.sessions.append(result['session'])
        return result

    def upload(self,name):
        path=self.data/name
        return json.loads(self.request('/upload',path.read_bytes(),
                          {'X-File-Name':quote(name),'Content-Type':'application/octet-stream'}))['file']

    def open(self,name='six.log'):
        return self.api('open',paths=[self.upload(name)])['session']

    def page(self,s,scope='filtered',start=0,limit=512):
        return self.api('page',session=s,scope=scope,start=start,limit=limit)

    def ids(self,s,scope='filtered'):
        return [row['id'] for row in self.page(s,scope)['rows']]

    def filtered(self,s,*rules,level=''):
        self.api('filter',session=s,rules=rules,level=level)
        return self.ids(s)

    def export(self,s,scope='filtered',fmt='msg',**extra):
        d=self.api('export',session=s,scope=scope,format=fmt,**extra)
        out=self.request(d['download'])
        require(len(out),d['bytes'])
        return out


def file01(c):
    s=c.open('upstream.log'); rows=(c.data/'upstream.log').read_bytes().splitlines()
    queries=[([], '',list(range(len(rows)))),([rule('RuntimeException')],'',[i for i,r in enumerate(rows) if b'RuntimeException' in r]),
             ([rule('^Binder$','tag',regex=True)],'',[i for i,r in enumerate(rows) if len(r.split(None,6))>5 and r.split(None,6)[5]==b'Binder']),
             ([], 'W',[i for i,r in enumerate(rows) if not r or r.split(None,6)[4] in [b'W',b'E',b'F']])]
    counts=[]
    for rules,level,expected in queries:
        require(c.filtered(s,*rules,level=level),expected);counts.append(len(expected))
    require(counts,[78,11,33,45]);return {'counts':counts}


def file02(c):
    require(c.ids(c.open()),list(range(6)));a=c.open('append.log');e=c.open('empty.log')
    require([r['msg'] for r in c.page(a)['rows']],['new-line']);require(c.ids(e),[])
    return 'six → append → empty checked as independent sessions'


def append(c):
    a,b=c.upload('six.log'),c.upload('append.log')
    first=c.api('open',paths=[a])['session']
    require(c.ids(first),list(range(6)))
    second=c.api('open',paths=[a,b])['session'];r=c.page(second,'full')['rows']
    require([v['msg'] for v in r[:6]],[v['msg'] for v in c.page(first,'full')['rows']])
    require(r[-1]['msg'],'new-line')
    require(len(r),8)
    if 'APPEND LOG' not in r[6]['raw'] or 'append.log' not in r[6]['raw']:raise AssertionError(r[6]['raw'])
    return '6 prior + path marker + appended line'


def no_final_lf(c):
    for name,content in [('a.log',b'same'),('b.log',b'tail')]: (c.data/name).write_bytes(content)
    s=c.api('open',paths=[c.upload('a.log'),c.upload('b.log')])['session']
    require([v['msg'] for v in c.page(s,'full')['rows'] if v['msg'] in ['same','tail']],['same','tail'])
    return 'source boundary keeps two unterminated records distinct'


def formats(c):
    s=c.open();r=c.page(s,'full')['rows']
    require([r[0][x] for x in ['time','pid','tid','lv','tag','msg']],['10:00:00.000','101','11','I','Net','timeout reach'])
    require(r[5]['msg'],'broken row');require(r[5]['pid'],'')
    return [r[0]['msg'],r[5]['msg']]


def longline(c):
    s=c.open('long.log');c.api('format',session=s,format='plain')
    r=c.page(s,'full')['rows'];expected=(c.data/'long.log').read_bytes().splitlines()
    require(len(r),2);require(r[1]['msg'],'after')
    if r[0].get('truncated'):
        size=r[0]['byteLength'];require(size,len(expected[0]));pos=0;observed=bytearray()
        while pos<size:
            part=c.api('lineChunk',session=s,id=0,offset=pos,limit=32768)
            chunk=bytes.fromhex(part['hex'])
            if not chunk or part['next']!=pos+len(chunk):raise AssertionError('invalid preview cursor')
            pos=part['next'];observed.extend(chunk)
        require(bytes(observed),expected[0])
    else:require(r[0]['msg'].encode(),expected[0])
    return {'firstBytes':len(expected[0]),'last':r[1]['msg']}


def builtin_formats(c):
    output={}
    for fmt,name in [('studio','studio.log'),('time','time.log')]:
        s=c.open(name);c.api('format',session=s,format=fmt)
        v=c.page(s)['rows'][0];require((v['tag'],v['lv'],v['msg']),('Test0','W','keep  spaces'))
        output[fmt]=[v['pid'],v['tag'],v['msg']]
    return output


def tags(c):
    s=c.open('tags.log')
    for expr,i in [('^zygote$',0),('^PackageManager$',1)]:require(c.filtered(s,rule(expr,'tag',regex=True)),[i])
    return [[0],[1]]


def filters(c,scenario):
    s=c.open()
    if scenario=='FLT-01':
        obs=[c.filtered(s),c.filtered(s,rule('timeout')),c.filtered(s,rule('timeout|panic',regex=True)),c.filtered(s)]
        require(obs,[list(range(6)),[0,1],[0,1,3],list(range(6))])
    elif scenario=='FLT-02':
        obs=c.filtered(s,rule('timeout'),rule('ignore',exclude=True));require(obs,[0])
    elif scenario=='FLT-03':
        obs=[c.filtered(s,rule('Net','tag')),c.filtered(s,rule('Disk','tag',exclude=True)),c.filtered(s,rule('Net','tag'),rule('105','pid')),c.filtered(s,rule('Net','tag'),rule('101','pid')),c.filtered(s,rule('14','tid'))]
        require(obs,[[0,3],[0,2,3,4,5],[],[0],[3]])
    elif scenario=='FLT-04':
        obs=[c.filtered(s,level=v) for v in ('V','W','E','')];require(obs,[list(range(6)),[1,3,5],[3,5],list(range(6))])
    elif scenario=='FLT-05':
        obs=[c.filtered(s,rule('SoloTag',k)) for k in ['msg','raw','tag']];require(obs,[[],[2],[2]])
    elif scenario=='FLT-06':
        obs=[c.filtered(s,rule(x,caseOn=sensitive)) for x in ('STRASSE','TIMEOUT') for sensitive in [False,True]];require(obs,[[4],[],[0,1],[]])
    elif scenario in ('FLT-07','FLT-10'):
        pattern='code[0-9]+' if scenario=='FLT-07' else 'timeout'
        before=c.filtered(s,rule(pattern,regex=True));require(before,[3] if scenario=='FLT-07' else [0,1])
        invalid='(?<=code)42' if scenario=='FLT-07' else '['
        try:c.filtered(s,rule(invalid,regex=True))
        except ValueError as e:
            if '422:' not in str(e):raise
        else:raise AssertionError('invalid expression accepted')
        require(c.ids(s),before);require(c.filtered(s,rule(r'alpha\|beta',regex=True)),[4]);require(c.filtered(s,rule('panic')),[3])
        obs={'retained':before,'recovery':[4,3]}
    else:raise ValueError(scenario)
    return obs


def bookmarks(c):
    s=c.open();c.api('bookmark',session=s,id=2,on=True);c.filtered(s,rule('timeout'))
    obs=[c.ids(s,'withBookmarks'),c.ids(s,'bookmarks'),c.ids(s,'withBookmarks')]
    c.api('bookmark',session=s,id=2,on=False);obs.append(c.ids(s,'withBookmarks'))
    require(obs,[[0,1,2],[2],[0,1,2],[0,1]])
    return obs


def search(c):
    s=c.open();require(c.filtered(s,rule('timeout')),[0,1])
    got=[c.api('find',session=s,scope=scope,pattern='idle',after=0).get('id') for scope in ['full','filtered']]
    require(got,[2,None]);require(c.ids(s),[0,1]);return got


def directions(c):
    s=c.open()
    obs=[c.api('find',session=s,scope='full',pattern='timeout',after=n,backwards=back)['id'] for n,back in [(0,False),(1,False),(1,True)]]
    require(obs,[1,None,0]);return obs


def exports(c):
    s=c.open();require(c.filtered(s,rule('timeout')),[0,1]);lines=(c.data/'six.log').read_bytes().splitlines(keepends=True)
    require(c.export(s),b'timeout reach\ntimeout ignore\n')
    require(c.export(s,'filtered','raw'),b''.join(lines[:2]));require(c.export(s,'full','raw'),b''.join(lines))
    require(len(c.export(s,'full','msg').splitlines()),6);return {'filteredMessageBytes':len(c.export(s)),'fullRows':6}


def binary(c):
    s=c.open('mixed.bin');original=(c.data/'mixed.bin').read_bytes()
    require(c.export(s,'full','source'),original);require(c.export(s,'full','raw'),original.replace(b'\r\n',b'\n')+b'\n')
    return {'sourceSha256':sha(c.data/'mixed.bin')}


def capture_parts(c,total,part,kind='command'):
    if kind=='adb':
        req={'kind':kind,'serial':'fixture-01','package':'com.example.audit','linesPerPart':part}
    else:
        req={'kind':'command','program':sys.executable,'args':[str(HERE/'fixtures.py'),'stream','--rows',str(total)],'linesPerPart':part}
    s=c.api('captureOpen',**req)['session']
    deadline=time.monotonic()+30
    while True:
        status=c.api('captureStatus',session=s)
        if status['state'] in ('finished','stopped'):break
        if time.monotonic()>=deadline or status['state'] in ('failed','blocked'):raise RuntimeError(str(status))
        time.sleep(.05)
    end=c.api('captureStop',session=s)
    parts=[c.request(v['download']) for v in end['volumes']]
    require(b''.join(parts),b''.join(record(n) for n in range(total)));counts=[len(p.splitlines()) for p in parts]
    expected=[min(part,total-i) for i in range(0,total,part)] if part else ([total] if total else [])
    require(counts,expected)
    return counts


def adb_fixture(bin_dir):
    # This process supplies discovery output; wrong UID or device produces different bytes.
    path=bin_dir/'adb'
    path.write_text(f"""#!{sys.executable}
import sys
from pathlib import Path
args=sys.argv[1:]
if args==['devices','-l'] and Path(__file__).with_name('offline.fixture').exists():
    print('List of devices attached\\nfixture-01 offline model:USB1')
elif args==['devices','-l']:
    print('List of devices attached\\nfixture-01 device model:USB1\\nfixture-02 offline model:USB2')
elif args==['-s','fixture-01','shell','pm','list','packages','-U']:
    print('package:com.example.audit uid:10123\\npackage:com.example.other uid:10124')
elif args==['-s','fixture-01','shell','ps']:
    if Path(__file__).with_name('slow-ps').exists():
        import time
        Path(__file__).with_name('ps-started').touch()
        time.sleep(1.0)
    print('USER PID PPID NAME\\nu0_a123 101 1 com.example.audit\\nu0_a123 203 1 com.example.audit:worker\\nu0_a124 333 1 com.example.other')
elif args in (['-s','fixture-01','logcat','-v','threadtime'],['-s','fixture-01','logcat','-v','time']):
    import time
    flag=Path(__file__).with_name('adb-phase');phase=flag.read_text() if flag.exists() else 'FIRST'
    if args[-1]=='time':
        print('11-20 23:29:26.908  W/Tag(  1376): SECOND',flush=True)
    else:
        print('01-02 10:00:00.000  101  11 I Stream  : '+phase,flush=True)
    while True:time.sleep(.03)
elif args==['-s','fixture-01','logcat','-v','threadtime','--uid=10123,10124']:
    for row in ['uid10123 pid101','uid10123 pid202','uid10123 pid203 :worker','uid10124 pid333']:print(row)
elif args==['-s','fixture-01','logcat','-v','threadtime','--uid=10124']:
    print('uid10124 pid333')
elif args==['-s','fixture-01','logcat','-v','threadtime','--uid=10123']:
    for i in range(5):print(f'01-02 10:00:00.000  101  11 I Stream  : seq={{i:08d}}')
else:
    print('unselected UID or device')
""")
    path.chmod(0o755)


def adb_case(c):
    require(c.api('devices')['devices'][1]['state'],'offline')
    pkgs=c.api('packages',serial='fixture-01')['packages'];require({p['uid'] for p in pkgs},{10123,10124})
    return {'reopenedVolumeRows':capture_parts(c,5,2,'adb'),'verifiedUID':10123}


def recent(c):
    token=c.upload('six.log');s=c.api('open',paths=[token])['session'];c.api('close',session=s)
    new=c.api('open',paths=[token])['session'];require(c.ids(new),list(range(6)));return 'closed source token reopened'


def wait_for(read, accepts, timeout=12):
    end=time.monotonic()+timeout
    while True:
        value=read()
        if accepts(value):return value
        if time.monotonic()>end:raise AssertionError(f'condition timed out; last value {str(value)[:240]}')
        time.sleep(.03)


def follow(c,path):
    return c.api('captureOpen',kind='file',path=str(path))['session']


def write(path,chunk):
    with path.open('ab') as f:f.write(chunk)


def texts(c,s):
    return [v['raw'] for v in c.page(s,'full')['rows']]


def live_one(c):
    path=c.data/'half line.log';path.write_bytes(b'one\n');s=follow(c,path)
    ids=[]
    for data,expected in [(b'',['one']),(b'tw',['one','tw']),(b'o\r',['one','two']),(b'\n',['one','two']),(b'three',['one','two','three'])]:
        if data:write(path,data)
        wait_for(lambda:c.api('captureStatus',session=s),lambda t:t['offset']>=path.stat().st_size)
        wait_for(lambda:texts(c,s),lambda current:[t.rstrip('\r') for t in current]==expected)
        if len(expected)>1:ids.append(c.ids(s,'full')[1])
    c.api('captureStop',session=s)
    require(ids,[1,1,1,1]);require(c.export(s,'full','source'),b'one\ntwo\r\nthree')
    return {'secondLineIds':ids,'export':'one\\ntwo\\r\\nthree'}


def live_two(c):
    path=c.data/'rotate.log';path.write_bytes(b'old-A\n');s=follow(c,path)
    wait_for(lambda:texts(c,s),lambda r:r==['old-A'])
    before=c.api('captureStatus',session=s);generations=[int(before['generation'])];changes=[]
    path.rename(c.data/'rotate.old');path.write_bytes(b'new-B\n')
    wait_for(lambda:texts(c,s),lambda r:r==['old-A','new-B'])
    st=c.api('captureStatus',session=s);generations.append(int(st['generation']));changes.append(st['change'])
    path.write_bytes(b'C\n')
    wait_for(lambda:texts(c,s),lambda r:r==['old-A','new-B','C'])
    st=c.api('captureStatus',session=s);generations.append(int(st['generation']));changes.append(st['change'])
    path.write_bytes(b'D\n')
    final=wait_for(lambda:texts(c,s),lambda r:r==['old-A','new-B','C','D'])
    st=c.api('captureStatus',session=s);generations.append(int(st['generation']));changes.append(st['change'])
    require(changes,['rotated','truncated','rewritten'])
    require(generations,list(range(generations[0],generations[0]+4)))
    items=c.api('sources',session=s)['sources'];keys=sorted([x['key'] for x in items],key=lambda k:int(k['generation']))
    require([c.export(s,'full','source',sourceKey=k) for k in keys],[b'old-A\n',b'new-B\n',b'C\n',b'D\n'])
    time.sleep(.25);require(texts(c,s),final)
    return {'rows':final,'generations':generations,'changes':changes,'sourceExports':4}


def command(c,args,**kw):
    return c.api('captureOpen',kind='command',program=sys.executable,args=args,linesPerPart=0,**kw)['session']


def live_four(c):
    s=command(c,['-u','-c',"import sys,time;print('partial',end='',flush=True);time.sleep(1.5);print();sys.exit(7)"])
    wait_for(lambda:texts(c,s),lambda r:r==['partial'])
    require(c.api('captureStatus',session=s)['state'],'running')
    st=wait_for(lambda:c.api('captureStatus',session=s),lambda t:t['state']=='failed')
    if '7' not in st['error']:raise AssertionError(st['error'])
    try:
        bad=c.api('captureOpen',kind='command',program=str(c.data/'missing-command'),args=[],linesPerPart=0)['session']
        reason=wait_for(lambda:c.api('captureStatus',session=bad),lambda t:t['state']=='failed')['error']
    except ValueError as e:reason=str(e)
    if not reason:raise AssertionError('missing executable produced no error')
    require(texts(c,s),['partial']);return {'exitCode':7,'retained':['partial'],'missingExecutableReported':True}


def live_six(c):
    p=c.data/'old-follow.log';p.write_bytes(b'old\n');a=follow(c,p)
    wait_for(lambda:texts(c,a),lambda r:r==['old'])
    b=command(c,['-c',"print('new')"]);write(p,b'late-old\n')
    wait_for(lambda:texts(c,a),lambda r:r==['old','late-old'])
    wait_for(lambda:texts(c,b),lambda r:r==['new'])
    f=c.open('append.log');require(texts(c,f),['new-line']);return [texts(c,a),texts(c,b),texts(c,f)]


def trigger(c,case):
    path=c.data/(case+'-stream.log');path.write_bytes(b'')
    pattern='fault[0-9]+' if case!='TRG-03' else 'same event'
    rule={'name':'one','pattern':pattern,'regex':True,'caseOn':False,'once':case=='TRG-01','action':'record'}
    rules=[rule,dict(rule,name='two')] if case=='TRG-03' else [rule]
    s=c.api('captureOpen',kind='file',path=str(path),triggers=rules)['session']
    hist=lambda:c.api('triggers',session=s)
    write(path,b'same event\n' if case=='TRG-03' else b'FAULT42\nFAULT43\nother\n')
    expected=1 if case in ('TRG-01','TRG-03') else 2
    state=wait_for(hist,lambda h:h['jobCount']>=expected);require(state['jobCount'],expected)
    counts=[state['jobCount']]
    if case!='TRG-03':
        r=state['rules'][0]
        c.api('triggerSet',session=s,id=r['id'],on=case=='TRG-01');write(path,b'FAULT44\n')
        wait_for(lambda:texts(c,s),lambda r:r[-1:] == ['FAULT44'])
        require(hist()['jobCount'],2);counts.append(hist()['jobCount'])
    if case=='TRG-03':
        require(state['jobs'][0]['id'],state['rules'][0]['id'])
        return {'desktopJobsPerRule':[1,0],'action':'record'}
    return {'jobs':counts,'rules':len(rules),'action':'record'}


def multi_format(c):
    s=c.open('tags.log')
    preview=c.api('previewFormat',session=s,format='multi',limit=4)
    c.api('format',session=s,format='multi')
    rows=c.page(s)['rows'][2:]
    got=[[r['pid'],r['tid'],r['tag'],r['msg']] for r in rows]
    require(got,[['0','0','Team Tag]}','spaced tag'],['0','0','','empty tag']])
    for i,text in enumerate(['spaced tag','empty tag'],2):require(preview['rows'][i]['columns'][-1],text)
    return {'parsed':got,'previewTotal':len(preview['rows'])}


def bad_format(c):
    s=c.open('custom.log')
    fmt=dict(delimiter=';',columns=['PID','level','message'],pidAt=0,levelAt=1,messageAt=2,
             levels={'NOTICE':'I','ALERT':'E'})
    c.api('format',session=s,format='custom',**fmt)
    require(c.filtered(s,level='W'),[1])
    try:c.api('format',session=s,format='custom',**dict(fmt,delimiter='[',delimiterRegex=True))
    except ValueError as e:
        if '422' not in str(e):raise
    else:raise AssertionError('invalid delimiter accepted')
    require(c.ids(s),[1]);require(c.page(s)['rows'][0]['msg'],'second')
    return {'retained':[1],'invalidDelimiter':'['}


def live_pause(c):
    s=command(c,[str(HERE/'fixtures.py'),'stream','--rows','20','--rate','5'])
    wait_for(lambda:len(c.ids(s,'full')),lambda n:n>=4)
    c.api('capturePause',session=s)
    st=c.api('captureStatus',session=s);require(st['state'],'paused')
    time.sleep(.45);next_state=c.api('captureStatus',session=s);require(next_state['offset'],st['offset'])
    c.api('captureResume',session=s)
    wait_for(lambda:c.api('captureStatus',session=s),lambda t:t['state']=='finished')
    expected=b''.join(record(i) for i in range(20));require(c.export(s,'full','source'),expected)
    return {'pausedOffset':st['offset'],'finalRows':20,'equalBytes':len(expected)}


def dual_uid(c):
    def grab(names):
        s=c.api('captureOpen',kind='adb',serial='fixture-01',packages=names,linesPerPart=0)['session']
        wait_for(lambda:c.api('captureStatus',session=s),lambda t:t['state']=='finished')
        return texts(c,s)
    both=grab(['com.example.audit','com.example.other'])
    require(both,['uid10123 pid101','uid10123 pid202','uid10123 pid203 :worker','uid10124 pid333'])
    one=grab(['com.example.other']);require(one,['uid10124 pid333'])
    return {'both':both,'selectedOther':one}


def adb_path(c):
    tool=c.data/'custom adb'
    tool.write_text(f'#!{sys.executable}\nimport sys\nprint("List of devices attached\\nCUSTOM device model:custom")\n')
    tool.chmod(0o755)
    c.api('prefsSet',key='adbPath',value=str(tool))
    try:require(c.api('devices')['devices'],[{'serial':'CUSTOM','state':'device','model':'custom'}])
    finally:c.api('prefsSet',key='adbPath',value='adb')
    return {'executable':'custom adb','device':'CUSTOM'}


def action_shell(c):
    path=c.data/'trig-source.log';path.write_bytes(b'')
    script=c.data/'observe-action';dest=c.data/'action-observed.txt'
    import shlex
    script.write_text(f'#!{sys.executable}\nfrom pathlib import Path\np=Path({str(dest)!r})\np.write_text("called\\n")\n')
    script.chmod(0o755)
    rules=[{'name':'shell observation','pattern':'capture test','regex':False,'caseOn':True,
            'once':True,'action':'shell','script':shlex.quote(str(script))}]
    s=c.api('captureOpen',kind='file',path=str(path),triggers=rules)['session'];write(path,b'capture test\n')
    wait_for(lambda:dest.exists(),bool);require(dest.read_text(),'called\n')
    j=c.api('triggers',session=s);require(j['jobCount'],1);return {'actions':1,'written':'called'}


def restart_command(c):
    target=c.data/'带 空格.stamp';target.write_text('input')
    script=c.data/'script.py'
    script.write_text("""import os,sys,time
from pathlib import Path
p=Path(sys.argv[1]);print(p.read_text(),flush=True);print(os.getpid(),flush=True)
for i in range(200):print(i,flush=True);time.sleep(.02)
""")
    s=command(c,['-u',str(script),str(target)])
    rows=wait_for(lambda:texts(c,s),lambda v:len(v)>=5);pid=int(rows[1])
    st=c.api('captureStop',session=s);wait_for(lambda:Path(f'/proc/{pid}').exists(),lambda exists:not exists)
    before=len(texts(c,s));key=(st['sourceId'],int(st['generation']))
    c.api('captureRestart',session=s,revision=st['revision'])
    more=wait_for(lambda:texts(c,s),lambda v:len(v)>before+2)
    require(more[before],'input');new_pid=int(more[before+1])
    if new_pid==pid:raise AssertionError('restart reused running child')
    state=c.api('captureStatus',session=s)
    new_key=(state['sourceId'],int(state['generation']))
    if new_key==key:raise AssertionError('restart reused previous source generation')
    c.api('captureStop',session=s);require(texts(c,c.open(target.name)),['input'])
    return {'oldChildExited':True,'differentNewPid':True,'sourceKeyBefore':key,'sourceKeyAfter':new_key,'pathArg':target.name}


def adb_offline(c):
    flag=c.data.parent/'offline.fixture';flag.touch()
    try:
        got=c.api('devices')['devices']
        if not any(d['serial']=='fixture-01' and d['state']=='offline' for d in got):raise AssertionError(got)
        try:c.api('captureOpen',kind='adb',serial='fixture-01',linesPerPart=0)
        except ValueError as err:
            if '400:' not in str(err):raise
        else:raise AssertionError('disconnected device accepted')
    finally:flag.unlink(missing_ok=True)
    require(c.api('devices')['devices'][0]['state'],'device');return {'unavailableRejected':True,'manuallyRediscovered':True}


def adb_formats(c):
    phase=c.data.parent/'adb-phase';phase.write_text('FIRST')
    s=c.api('captureOpen',kind='adb',serial='fixture-01',linesPerPart=0)['session']
    wait_for(lambda:texts(c,s),lambda t:any('FIRST' in r for r in t))
    st=c.api('captureStatus',session=s)
    c.api('captureSwitchFormat',session=s,revision=st['revision'],logcatFormat='time')
    rows=wait_for(lambda:c.page(s,'full')['rows'],lambda rr:any(r['msg']=='SECOND' for r in rr))
    second=next(r for r in rows if r['msg']=='SECOND');require([second['tag'],second['lv']],['Tag','W'])
    st=c.api('captureStatus',session=s);phase.write_text('THIRD')
    c.api('captureSwitchFormat',session=s,revision=st['revision'],logcatFormat='threadtime')
    rows=wait_for(lambda:c.page(s,'full')['rows'],lambda rr:any(r['msg']=='THIRD' for r in rr))
    third=next(r for r in rows if r['msg']=='THIRD');require([third['pid'],third['tag']],['101','Stream'])
    c.api('captureStop',session=s);offline=builtin_formats(c)
    keys=[v['key'] for v in c.api('sources',session=s)['sources']]
    parts=[c.export(s,'full','source',sourceKey=k) for k in keys]
    for marker in ('FIRST','SECOND','THIRD'):require(sum(marker.encode() in x for x in parts),1)
    phase.unlink()
    return {'verifiedLogcatArguments':['-v threadtime','-v time','-v threadtime'],'sourceCount':len(parts),'markers':['FIRST','SECOND','THIRD'],'offline':offline}


def imported_processes(c):
    from concurrent.futures import ThreadPoolExecutor
    pkgs=c.api('packages',serial='fixture-01')['packages']
    audit=next(p for p in pkgs if p['name']=='com.example.audit')
    entries=[(int(r['pid']),r['name']) for r in audit['processes']]
    require(sorted(entries),[(101,'com.example.audit'),(203,'com.example.audit:worker')])
    s=c.api('captureOpen',kind='adb',serial='fixture-01',linesPerPart=0)['session']
    wait_for(lambda:c.page(s)['rows'],bool)
    process=c.api('captureProcesses',session=s)
    require(c.page(s)['rows'][0]['process'],'com.example.audit')
    require(next(p for p in process['processes'] if p['pid']==101)['user'],'u0_a123')
    f=c.open();require(c.page(f)['rows'][0].get('process'),None)
    slow=c.data.parent/'slow-ps';entered=c.data.parent/'ps-started';slow.touch()
    try:
        with ThreadPoolExecutor(1) as pool:
            pending=pool.submit(c.api,'captureProcesses',session=s)
            wait_for(entered.exists,bool)
            start=time.monotonic();c.api('captureStop',session=s);elapsed=time.monotonic()-start
            if pending.done():raise AssertionError('capture stop waited for fake slow ps')
            try:pending.result()
            except ValueError as e:
                if '409:' not in str(e):raise
    finally:slow.unlink(missing_ok=True);entered.unlink(missing_ok=True)
    return {'scopedProcesses':entries,'offlinePid101':None,'slowPsMs':1000,'concurrentStopMs':round(elapsed*1000,1)}



def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--bridge',type=Path,required=True);p.add_argument('--sample',type=Path)
    p.add_argument('--output',type=Path,required=True);args=p.parse_args()
    with tempfile.TemporaryDirectory(prefix='logbat-client-checks-') as tmp:
        root=Path(tmp);data=root/'fixtures';cmd=[sys.executable,HERE/'fixtures.py','prepare',data]
        if args.sample:cmd+=['--sample',args.sample.resolve()]
        run(cmd);adb_fixture(root)
        server=subprocess.Popen([sys.executable,ROOT/'client/serve.py','--bridge',args.bridge.resolve(),'--capture-dir',root/'recordings','--profile-dir',root/'profile'],
            stdout=subprocess.PIPE,text=True,env={**os.environ,'PATH':str(root)+os.pathsep+os.environ['PATH']},
            start_new_session=True)
        try:
            url=server.stdout.readline().strip()
            if not url.startswith('http://127.0.0.1:'):raise RuntimeError('local host failed to start')
            c=Client(url,data)
            checks=[('FILE-02',file02,False),('FILE-03',append,False),('FILE-07',no_final_lf,False),
                    ('FMT-01',formats,False),('FMT-02',longline,True),('FMT-03',builtin_formats,False),('FMT-04',tags,True)]
            if args.sample:checks.append(('FILE-01',file01,True))
            for n in [1,2,3,4,5,6,7,10]:
                case=f'FLT-{n:02}';checks.append((case,lambda client,key=case:filters(client,key),n in (1,4,7,10)))
            checks += [('NAV-01',bookmarks,True),('NAV-03',search,False),('NAV-04',directions,False),
                       ('OUT-01',exports,True),('OUT-04',binary,True),('CFG-01',recent,False),
                       ('CAP-01',lambda c:capture_parts(c,3,2),False),
                       ('CAP-02',lambda c:[capture_parts(c,n,2) for n in (0,1,2,4,5)]+[capture_parts(c,5,0)],True),
                       ('ADB-03',adb_case,False),('E2E-02',adb_case,False),
                       ('FMT-05',multi_format,True),('FMT-07',bad_format,False),('LIVE-03',live_pause,True),
                       ('ADB-07',imported_processes,False),('ADB-08',adb_formats,False),('ADB-06',adb_offline,False),('LIVE-05',restart_command,True),('ADB-02',adb_path,False),('ADB-04',dual_uid,False),('TRG-04',action_shell,False),
                       ('LIVE-01',live_one,True),('LIVE-02',live_two,True),('LIVE-04',live_four,True),('LIVE-06',live_six,False)]
            for case in ('TRG-01','TRG-02','TRG-03'):
                checks.append((case,lambda client,key=case:trigger(client,key),False))
            with (HERE/'runs.csv').open(encoding='utf-8-sig',newline='') as f:
                results={r['编号']:{'status':'not_run','definition':r['定义文件']} for r in csv.DictReader(f)}
            for case,func,complete in checks:
                try:
                    obs=func(c);results[case]={'status':'pass' if complete else 'partial','observed':obs}
                except Exception as e:results[case]={'status':'failed_check','error':str(e)[:900]}
                finally:
                    for s in c.sessions:
                        try:c.api('close',session=s)
                        except ValueError:pass
                    c.sessions.clear()
                print(case,results[case]['status'],flush=True)
        finally:
            if server.poll() is None:
                os.killpg(server.pid,signal.SIGINT)
                try:server.wait(timeout=10)
                except subprocess.TimeoutExpired:os.killpg(server.pid,signal.SIGKILL);server.wait()
        args.output.write_text(json.dumps({'scope':'local HTTP → Rust process; Linux; adb fixture subprocess; user input, native UI and physical devices separately assessed',
            'system':platform.platform(),'bridge_sha256':sha(args.bridge),'fixtures':{p.name:sha(p) for p in sorted(data.iterdir())},'scenarios':results},ensure_ascii=False,indent=2)+'\n')
    return 1 if any(r['status']=='failed_check' for r in results.values()) else 0


if __name__=='__main__':
    sys.exit(main())
