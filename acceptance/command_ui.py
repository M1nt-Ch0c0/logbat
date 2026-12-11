"""Exercise persisted toolbar commands through Chromium and a real local child."""
import argparse
import json
from pathlib import Path
import sys
import tempfile

from browser_checks import Window, host, sync_playwright
from run import ROOT, sha


def verify(args):
    args.bridge = args.bridge.resolve()
    with tempfile.TemporaryDirectory() as work, sync_playwright() as pw:
        root = Path(work)
        record = root / "saved arguments.txt"
        script = root / "read command.py"
        script.write_text("from pathlib import Path\nimport sys\nwith Path(sys.argv[1]).open('a', encoding='utf-8') as f: print(sys.argv[2],file=f)\nprint('done')\n")
        browser = pw.chromium.launch(executable_path=args.chromium)
        expected = "日志 argument with spaces"
        def start_window(url):
            return Window(browser,url,root)
        with host(args,root,"TRG-05") as url:
            w = start_window(url)
            w.menu("工具","commands")
            w.p.locator("#cmdName").fill("记录输入")
            w.p.locator("#cmdProgram").fill(sys.executable)
            w.p.locator("#cmdArgs").fill("\n".join([str(script),str(record),expected]))
            w.p.locator("#cmdPinned").check()
            w.p.locator('[data-capture="saveCommand:"]').click()
            w.p.locator('[data-capture^="editCommand:"]').wait_for()
            w.p.locator('[data-capture^="editCommand:"]').click()
            w.p.locator("#cmdName").fill("运行受测命令")
            w.p.locator('[data-capture^="saveCommand:"]').click()
            w.p.locator('[data-capture="dismiss"]').click()
            w.p.get_by_role("button",name="运行受测命令",exact=True).click()
            w.p.get_by_role("button",name="取消",exact=True).click()
            assert not record.exists()
            w.ctx.close()
        with host(args,root,"TRG-05") as url:
            w = start_window(url)
            w.p.get_by_role("button",name="运行受测命令",exact=True).click()
            w.p.locator('[data-capture^="confirmCommand:"]').click()
            w.p.locator('tr[data-pane=full]').filter(has_text="done").wait_for()
            assert record.read_text(encoding="utf-8").splitlines() == [expected]
            w.menu("工具","commands")
            w.p.locator('[data-capture^="deleteCommand:"]').click()
            w.p.locator('[data-capture^="runCommand:"]').first.wait_for(state="detached")
            w.ctx.close()
        with host(args,root,"TRG-05") as url:
            w = start_window(url)
            w.menu("工具","commands")
            assert not w.p.locator('[data-capture^="runCommand:"]').count()
            assert record.read_text(encoding="utf-8").splitlines() == [expected]
            w.ctx.close()
        browser.close()
    return {"TRG-05":{"status":"pass","environment":"Linux Chromium and Rust bridge","bridgeSha256":sha(args.bridge),
            "observed":{"pinnedAfterRestart":True,"runsAfterCancel":0,"confirmedRuns":1,
                        "recordedArgument":expected,"presentAfterDeleteAndRestart":False}}}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bridge",type=Path,default=ROOT/"target/debug/logbat-bridge")
    parser.add_argument("--chromium",default="/usr/bin/chromium")
    parser.add_argument("--output",type=Path)
    args=parser.parse_args()
    value=json.dumps(verify(args),ensure_ascii=False,indent=2)+"\n"
    if args.output:
        args.output.write_text(value)
    print(value,end="")
