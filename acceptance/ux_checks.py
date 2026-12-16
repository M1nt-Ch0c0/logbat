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


def export_draft(w):
    w.load()
    w.condition('timeout')
    w.ids([0, 1])
    auto = w.p.locator('#autoApply')
    auto.uncheck()
    w.condition('idle')
    w.p.keyboard.press('Control+Shift+s')
    w.p.locator('#expScope:focus').wait_for()
    info = w.p.locator('#expInfo')
    warning = '新条件尚未应用。将导出上次生效的筛选结果（2 行）。'
    require(info.inner_text(), warning)
    scope = w.p.locator('#expScope')
    scope.select_option('full')
    require(info.inner_text(), '按原行顺序导出，每条一行。')
    scope.select_option('filtered')
    require(info.inner_text(), warning)
    w.p.locator('#expFmt').select_option('msg')
    with w.p.expect_download() as download:
        w.act('submit')
    require(Path(download.value.path()).read_bytes(), b'timeout reach\ntimeout ignore\n')
    auto.check()
    w.ids([2])
    w.condition('(', regex=True)
    w.p.locator('#quickStatus.error').wait_for()
    w.act('export')
    require(info.inner_text(), '筛选条件无效。将导出上次生效的筛选结果（1 行）。')


def export_pending(w):
    w.load()
    p = w.p
    # Pause the response from the real bridge, after it has changed the filter.
    p.evaluate("""() => {
        const request = window.logbatRequest;
        window.logbatRequest = async (...args) => {
            const response = await request(...args);
            if (JSON.parse(args[1]?.body || '{}').op === 'filter')
                await new Promise(resolve => window.releaseFilter = resolve);
            return response;
        };
    }""")
    p.locator('[data-filter="0:pattern"]').fill('timeout')
    p.wait_for_function('() => !!window.releaseFilter')
    w.act('export')
    submit = p.locator('#dlgFoot [data-do=submit]')
    scope = p.locator('#expScope')
    require(submit.is_disabled(), True)
    scope.select_option('full')
    require(submit.is_enabled(), True)
    scope.select_option('filtered')
    require(submit.is_disabled(), True)
    p.evaluate('window.releaseFilter()')
    p.locator('#expInfo').filter(has_text='将导出 2 条筛选结果').wait_for()
    require(submit.is_enabled(), True)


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


def pane_drag(w):
    p = w.p
    (w.data / 'panes.log').write_bytes((w.data / 'six.log').read_bytes() * 100)
    w.load('panes.log', 600)
    w.condition('timeout')
    p.locator('[aria-label=筛选结果] .count').filter(has_text='200').wait_for()
    full = p.locator('[data-scroll=full]')
    filtered = p.locator('[data-scroll=filtered]')
    filtered.evaluate('s => s.scrollTop = 320')
    full.evaluate('s => s.scrollTop = 1920')
    w.row(72, 'full').click()
    w.row(42).click()
    before = [s.evaluate('s => s.scrollTop') for s in [filtered, full]]
    require(all(before), True)
    first = p.locator('.pane').first
    second = p.locator('.pane').last

    def drag(source, target, cancel=False):
        a = source.locator('.paneHead strong').bounding_box()
        b = target.bounding_box()
        p.mouse.move(a['x'] + 5, a['y'] + 5)
        p.mouse.down()
        p.mouse.move(b['x'] + b['width'] / 2, b['y'] + b['height'] / 2, steps=5)
        require(p.locator('.swapTarget').count(), int(source != target))
        if cancel:
            p.keyboard.press('Escape')
        p.mouse.up()
        require(p.locator('.draggingPane, .swapTarget').count(), 0)

    drag(first, first)
    drag(first, second, cancel=True)
    require(first.get_attribute('aria-label'), '筛选结果')
    drag(first, second)
    require(full.bounding_box()['x'] < filtered.bounding_box()['x'], True)
    require([s.evaluate('s => s.scrollTop') for s in [filtered, full]], before)
    require(w.row(42).get_attribute('aria-selected'), 'true')
    require(w.row(72, 'full').get_attribute('aria-selected'), 'true')
    require(p.evaluate('document.activeElement.dataset.scroll'), 'filtered')
    w.act('locate')
    p.locator('tr[data-pane=full][data-idx="42"][aria-selected=true]').wait_for()
    w.menu('视图', 'rotate')
    drag(second, first)
    require(filtered.bounding_box()['y'] < full.bounding_box()['y'], True)
    w.menu('视图', 'swapPanes')
    w.act('filtered')
    drag(first, first)
    require(full.count(), 0)
    p.reload(wait_until='networkidle')
    w.load()
    require(first.get_attribute('aria-label'), '全文上下文')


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


def filtered_tail_before_poll(w):
    # Hold a real capture response until both panes have already painted its rows.
    p = w.p
    path = w.data / 'delayed.log'
    line = b'01-02 10:00:00.000  101  11 I Net   : include\n'
    path.write_bytes(line * 400)
    w.menu('采集', 'followfile')
    p.locator('#livePath').fill(str(path))
    p.locator('[data-capture=start]').click()
    w.row(399).wait_for()
    for start in [400, 630]:
        if start == 630:
            w.row(629, 'full').click()
            w.act('bookmark')
            w.row(629, 'full').locator('.bookmarked').wait_for()
            w.act('follow')
            w.condition('include')
            p.wait_for_function("()=>document.querySelector('[aria-label=筛选结果] small').textContent.includes('629 条匹配')")
        p.evaluate("""n=>{
            const request = window.logbatRequest;
            window.releaseStatus = null;
            window.logbatRequest = async (...args)=>{
                const r = await request(...args);
                if (JSON.parse(args[1].body).op === 'captureStatus' && (await r.clone().json()).total === n) {
                    window.logbatRequest = request;
                    await new Promise(resolve => window.releaseStatus = resolve);
                }
                return r;
            };
        }""", start + 60)
        with path.open('ab') as out:
            out.write(line * 60)
        p.wait_for_function('()=>!!window.releaseStatus')
        w.menu('视图', 'rotate')
        w.row(start + 59).wait_for()
        p.locator('[data-scroll=filtered]').evaluate('s=>s.scrollTop-=4000')
        p.wait_for_function("()=>document.querySelector('[data-do=follow]').textContent.startsWith('筛选')")
        with path.open('ab') as out:
            out.write(line * 169 + line.replace(b'include', b'other'))
        p.evaluate("""n=>{
            const refresh = window.logbatClient.refresh;
            window.finalStatusSeen = false;
            window.logbatClient.refresh = (...args)=>{
                refresh(...args);
                if (args[1] === n) {
                    window.finalStatusSeen = true;
                    window.logbatClient.refresh = refresh;
                }
            };
            window.releaseStatus();
        }""", start + 230)
        p.wait_for_function('()=>window.finalStatusSeen')
        w.row(start + 229, 'full').wait_for()
        added = 170 if start == 400 else 169
        require(p.locator('[data-do=follow]').inner_text(), f'筛选 · 查看新增 {added} 行')
        w.act('follow')
        w.row(start + 229 if start == 400 else start + 228).wait_for()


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
        for case in [export_scope, export_draft, export_pending, pane_focus, pane_drag, resume_filter, filtered_tail_before_poll]:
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
