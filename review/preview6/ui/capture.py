"""Capture the real desktop client with a disposable profile and synthetic logs."""
import argparse
import json
import shutil
import signal
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[3]


def fixture(path):
    # Keep the example independent of the standard 400k timing fixture.
    messages = [
        "D Cache: read cart snapshot",
        "I Cart:  3 items in cart",
        "I Auth:  access token valid",
        "D Net:   connecting to gateway",
        "I Order: checkout started",
        "I Pay:   POST /payments",
        "D Net:   waiting for reply",
        "W Pay:   timeout after 3000 ms",
        "I Retry: retry started",
        "I Pay:   payment accepted",
        "I Order: receipt sent",
        "D Cache: cart cleared",
    ]
    hits = []
    with path.open("w", encoding="utf8", newline="\n") as f:
        for i in range(400_000):
            source = messages[i % len(messages)]
            if i % len(messages) == 7:
                if i % 30000 == 7:
                    source = f"W Pay:   timeout · order #{1700+i//30000}"
                    hits.append((i, source.split(':')[1].strip()))
                else:
                    source = "D Pay:   response received"
            sec, ms = divmod(i*67, 1000)
            h, sec = divmod(sec, 3600)
            m, sec = divmod(sec, 60)
            f.write(f"05-12 {10+h:02}:{m:02}:{sec:02}.{ms:03}  1280  2051 {source}\n")
    return hits


def capture(browser, url, path, hits, out):
    page = browser.new_page(viewport={"width": 1280, "height": 698}, accept_downloads=True)
    page.set_default_timeout(12000)
    errors, points = [], {}
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.goto(url, wait_until='networkidle')

    def snap(name, selector=None, wait=240):
        if selector:
            node = page.locator(selector).first
            node.hover()
            box = node.bounding_box()
            points[name] = [round(box['x'] + min(box['width']/2, 92)), round(box['y']+box['height']/2)]
        page.wait_for_timeout(wait)
        page.screenshot(path=out/(name+'.png'))

    def count(kind, expected):
        page.wait_for_function("""([kind,n]) => document.querySelector('.pane[aria-label="'+kind+'"] .count')
            ?.textContent.replaceAll(',','') === String(n)""", arg=['全文上下文' if kind=='full' else '筛选结果', expected])

    snap('start', '#launch [data-do="open"]', 700)
    with page.expect_file_chooser() as picker:
        page.locator('#launch [data-do="open"]').click()
    picker.value.set_files(path)
    page.locator('tr[data-pane="full"][data-idx="0"]').wait_for()
    count('full', 400000)
    count('filtered', 400000)
    field = '[data-filter="0:pattern"]'
    snap('open',field)
    page.locator(field).click()
    for i, ch in enumerate('timeout'):
        page.keyboard.type(ch)
        snap('key'+str(i),wait=58)
    count('filtered', len(hits))
    index = hits[5][0]
    row = f'tr[data-pane="filtered"][data-idx="{index}"]'
    snap('filtered',row)
    page.locator(row).click()
    locate = '[data-do="locate"]'
    snap('select',locate)
    page.locator(locate).click()
    page.locator(f'tr[data-pane="full"][data-idx="{index}"][aria-selected=true]').wait_for()
    snap('context',wait=600)
    export = '#toolgroups [data-do="export"]'
    snap('export',export)
    page.locator(export).click()
    page.locator('#expScope').select_option('filtered')
    page.locator('#expFmt').select_option('msg')
    snap('dialog','#dlg [data-do="submit"]')
    with page.expect_download() as dl:
        page.locator('#dlg [data-do="submit"]').click()
    text = dl.value.path().read_text(encoding='utf8')
    assert text.splitlines() == [s for i,s in hits], text
    snap('saved',wait=140)
    assert not errors, errors
    (out/'points.json').write_text(json.dumps(points))
    print(f"Verified 400000 rows, {len(hits)} matches, row {index} selected and export matched exactly.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output',type=Path)
    parser.add_argument('--chromium',default=shutil.which('chromium'))
    args=parser.parse_args()
    args.output.mkdir(exist_ok=True,parents=True)
    with TemporaryDirectory() as temp:
        root = Path(temp)
        path = root/'checkout.log'
        hits = fixture(path)
        command = [sys.executable, str(ROOT/'client/serve.py'), '--profile-dir', str(root/'profile'),
                   '--capture-dir', str(root/'captures')]
        with subprocess.Popen(command,cwd=root,stdout=subprocess.PIPE,text=True) as proc:
            try:
                url = proc.stdout.readline().strip()
                with sync_playwright() as pw:
                    browser = pw.chromium.launch(executable_path=args.chromium)
                    try:
                        capture(browser,url,path,hits,args.output)
                    finally:
                        browser.close()
            finally:
                proc.send_signal(signal.SIGINT)
                proc.wait(timeout=10)


if __name__ == '__main__':
    main()
