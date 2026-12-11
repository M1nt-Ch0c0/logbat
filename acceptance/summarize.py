"""Produce one row per scenario and preserve execution-layer verdicts."""
import argparse
import csv
import json
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
LABEL = {'pass':'通过','partial':'部分实测','failed_check':'检查失败','not_run':'未执行'}

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output',type=Path,default=HERE/'current-run.csv')
    args=parser.parse_args()
    reports={label:json.loads((HERE/name).read_text())['scenarios'] for label,name in [
        ('Rust v1 与 LogNote 对照','linux-model-results.json'),
        ('本机服务接口','linux-client-results.json'),
        ('Linux Chromium','linux-browser-results.json'),('Linux 长缓冲滚动','linux-scroll-results.json'),
        ('Linux 实时窗口','linux-live-browser-results.json'),('Linux 设备窗口','linux-device-browser-results.json')]}
    with (HERE/'runs.csv').open(encoding='utf-8-sig',newline='') as src:
        scenarios=list(csv.DictReader(src))
    keys={row['编号'] for row in scenarios}
    if len(keys)!=119 or len(scenarios)!=119 or any(set(results)!=keys for results in reports.values()):
        raise ValueError('所有报告必须覆盖相同的 119 个唯一编号')
    comparisons=(HERE.parent/'review/lognote-session/rerun.csv')
    with comparisons.open(newline='') as src:
        paired=list(csv.DictReader(src))
    groups={}
    for r in paired:
        if r['rows']=='400000':
            groups.setdefault((r['input'],r['round']),[]).append(r)
    benchmark=bool(groups) and all(len(pair)==2 and {r['engine'] for r in pair}=={'logbat','lognote'}
            and all(len({r[key] for r in pair})==1 for key in ('kept','row_hash','page_hash'))
            for pair in groups.values())
    supplemental={}
    commands=json.loads((HERE/'linux-command-results.json').read_text())
    if commands.get('TRG-05',{}).get('status')=='pass':
        supplemental['TRG-05']='工具栏跨进程恢复，取消0次，确认1次，参数完整，删除后重启不可调用。见 linux-command-results.json'
    if benchmark:supplemental['PERF-07']='配对模型复测，固定输入和100页校验，见 review/lognote-session/rerun.csv'
    live=reports['Linux 实时窗口']['E2E-03']
    if live['status']=='partial':supplemental['PERF-03']='40万起始行、追加6万行、选区与跟尾检查，见 linux-live-browser-results.json；低回滚上限待测'
    if live['status']=='failed_check':supplemental['PERF-03']='40万行实际跟随检查失败，见 linux-live-browser-results.json 的 E2E-03'
    if reports['Linux Chromium']['CFG-01']['status'] in ('partial','pass') and reports['Linux Chromium']['CFG-02']['status'] in ('partial','pass'):
        supplemental['E2E-04']='单文件旧版 XML 加双同名文件分开恢复已分别测；整套旧配置迁移待测'
    counts=Counter()
    with args.output.open('w',encoding='utf-8-sig',newline='') as dest:
        writer=csv.writer(dest)
        writer.writerow(['编号','定义文件',*reports,'原生 macOS','原生 Windows','实体 Android','专项证据与限制','Linux 实测范围'])
        for row in scenarios:
            case=row['编号'];states=[results[case]['status'] for results in reports.values()]
            coverage='已执行检查' if case in supplemental or any(v!='not_run' for v in states) else '尚无本轮证据'
            counts[coverage]+=1
            writer.writerow([case,row['定义文件'],*(LABEL[s] for s in states),'未执行','未执行','未执行',supplemental.get(case,''),coverage])
    print(dict(counts))

if __name__=='__main__':
    main()
