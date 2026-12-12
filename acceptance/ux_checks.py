"""Reproduce multi-step desktop interactions on the local host with real Chromium and Rust."""
import argparse
from pathlib import Path
import shutil
import sys
import tempfile

from playwright.sync_api import sync_playwright

from browser_checks import Window, host
from client_checks import require
from run import HERE, ROOT, run


def export_scope(w):
    w.load()
    w.condition('timeout')
    w.ids([0, 1])
    w.menu('文件', 'export')
    scope = w.p.locator('#expScope')
    fmt = w.p.locator('#expFmt')
    for value in ['bookmarks', 'full', 'filtered']:
        scope.select_option(value)
        fmt.select_option('source')
        require(scope.is_disabled(), True)
        require(scope.input_value(), 'full')
        w.p.locator('#expSource option').first.wait_for(state='attached')
        fmt.select_option('raw')
        require(scope.is_enabled(), True)
        require(scope.input_value(), value)
    fmt.select_option('msg')
    with w.p.expect_download() as download:
        w.act('submit')
    require(Path(download.value.path()).read_bytes(), b'timeout reach\ntimeout ignore\n')


def pane_focus(w):
    w.load()
    w.condition('timeout')
    w.ids([0, 1])
    w.row(3, 'full').click()
    w.row(1).click()
    key = w.p.keyboard.press
    for _ in range(20):
        key('Tab')
        if w.p.evaluate('document.activeElement.dataset.scroll') == 'full':
            break
    require(w.p.evaluate('document.activeElement.dataset.scroll'), 'full')
    require(w.p.locator('#footRight').inner_text().splitlines()[0], '原行 3')
    key('Control+c')
    raw = (w.data / 'six.log').read_text(encoding='utf-8').splitlines()[3]
    w.p.wait_for_function('async line => (await navigator.clipboard.readText()) === line', arg=raw)
    key('Enter')
    require(w.p.locator('#dlgTitle').inner_text(), '原行 3')
    key('Escape')
    key('Control+b')
    w.ids([0, 1, 3])
    w.act('onlyBooks')
    w.ids([3])


def resume_filter(w):
    w.load()
    w.condition('timeout')
    w.ids([0, 1])
    auto = w.p.locator('#autoApply')
    auto.uncheck()
    w.condition('panic')
    w.ids([0, 1])
    w.load('append.log', 1)
    auto.check()
    w.ids([0])
    before = w.network['filter', 200]
    w.act('tab:0')
    require(auto.is_checked(), True)
    require(w.p.locator('[data-filter="0:pattern"]').input_value(), 'panic')
    w.ids([3])
    w.p.locator('#quickStatus').wait_for(state='hidden')
    require(w.export(), b'panic code42\n')
    w.act('tab:1')
    w.ids([0])
    w.act('tab:0')
    w.ids([3])
    require(w.network['filter', 200], before + 1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bridge', type=Path, default=ROOT / 'target/release/logbat-bridge')
    parser.add_argument('--chromium', default=shutil.which('chromium'))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='logbat-ux-') as work, sync_playwright() as pw:
        temp = Path(work)
        data = temp / 'data'
        run([sys.executable, HERE / 'fixtures.py', 'prepare', data])
        browser = pw.chromium.launch(executable_path=args.chromium, args=['--disable-dev-shm-usage'])
        print('Chromium', browser.version)
        for case in [export_scope, pane_focus, resume_filter]:
            with host(args, temp, case.__name__) as url:
                w = Window(browser, url, data)
                try:
                    case(w)
                    require(w.errors, [])
                    print(case.__name__, 'PASS')
                finally:
                    w.ctx.close()
        browser.close()


if __name__ == '__main__':
    main()
