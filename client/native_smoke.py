"""Run the desktop host, or verify a packaged copy through its normal startup path."""
import argparse
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time
import zipfile


def exercise_tail(window, wait_for, report):
    """Check actual WebView geometry beyond the virtual scroll-height cap."""
    with tempfile.TemporaryDirectory() as temp:
        source = Path(temp) / "tail.log"
        source.write_bytes(b"01-02 10:00:00.000  101  11 I Net   : ok\n" * 455417)
        window.run_js("document.querySelector('[data-do=wrap]').click()")
        window.run_js("window.logbatClient.nativeCommand('followfile')")
        wait_for("!!document.querySelector('#livePath')")
        window.run_js("document.querySelector('#livePath').value=" + json.dumps(str(source)) +
                      ";document.querySelector('[data-capture=start]').click()")
        wait_for("!!document.querySelector('[data-do=follow]')")
        window.run_js("""window.checkTail = (last, pane='full') => {
            const sc = document.querySelector('[data-scroll='+pane+']');
            const row = sc.querySelector('tr[data-idx="'+last+'"]');
            const first = sc.querySelector('tr[data-pos]');
            return !!row && Math.abs(sc.scrollHeight-sc.scrollTop-sc.clientHeight) <= 2 &&
              first.getBoundingClientRect().top <= sc.querySelector('th').getBoundingClientRect().bottom + 2 &&
              Math.abs(row.getBoundingClientRect().bottom - sc.getBoundingClientRect().top - sc.clientHeight) <= 2;
        }; void 0""")
        wait_for("window.checkTail(455416)")
        for first in ('full', 'filtered'):
            window.run_js("window.logbatClient.nativeCommand('swapPanes')")
            wait_for(f"document.querySelector('#panels > :first-child [data-scroll={first}]') && "
                     "window.checkTail(455416) && window.checkTail(455416, 'filtered')")
        report["paneSwap"] = True
        header = "document.querySelector('[data-scroll=full] th:last-child').getBoundingClientRect().left"
        wait_for("document.querySelector('[data-do=follow]').getAttribute('aria-pressed') === 'true'")
        origin = window.run_js(header)
        window.run_js("document.querySelector('[data-do=follow]').click()")
        wait_for("document.querySelector('[data-do=follow]').getAttribute('aria-pressed') === 'false'")
        with source.open("ab") as out:
            out.write((b"01-02 10:00:00.000  101  11 I DeviceNetworkServiceLongTag : " + b"x"*400 + b"\n")*350)
        wait_for("document.querySelector('[data-do=follow]').textContent.includes('350')")
        window.run_js("document.querySelector('[data-do=follow]').click()")
        wait_for("window.checkTail(455766)")
        if abs(window.run_js(header) - origin) > 1:
            raise RuntimeError("Message column moved during tail refresh")
        window.run_js("document.querySelector('[data-do=wrap]').click()")
        with source.open("ab") as out:
            out.write(b"01-02 10:00:00.000  101  11 I Net   : end\n"*60)
        wait_for("window.checkTail(455826)")
        report["tailRows"] = 455827
        wait_for("window.checkTail(455826, 'filtered')")
        window.run_js("document.querySelector('[data-scroll=filtered]').scrollTop -= 5000")
        wait_for("document.querySelector('[data-do=follow]').textContent.startsWith('筛选')")
        with source.open("ab") as out:
            out.write(b"01-02 10:00:00.000  101  11 I Net   : more\n"*170)
        wait_for("window.checkTail(455996)")
        wait_for("document.querySelector('[data-do=follow]').textContent.includes('170')")
        if window.run_js("window.checkTail(455996, 'filtered') ? 'moved' : 'paused'") != "paused":
            raise RuntimeError("Filtered pane unexpectedly resumed")
        window.run_js("document.querySelector('[data-do=follow]').click()")
        wait_for("window.checkTail(455996, 'filtered') && window.checkTail(455996)")
        report["independentTail"] = 455997
        window.run_js("window.logbatClient.nativeCommand('stop')")
        wait_for("!!document.querySelector('[data-capture=restart]')")
        window.run_js("document.querySelector('[data-capture=dismiss]').click()")


def exercise_window(webview, report):
    window = None
    try:
        deadline = time.monotonic() + 45
        while not webview.windows and time.monotonic() < deadline:
            time.sleep(0.05)
        if not webview.windows:
            raise TimeoutError("Native window did not start")
        window = webview.windows[0]

        def wait_for(condition):
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                if window.run_js(f"({condition}) ? 'ready' : 'waiting'") == "ready":
                    return
                time.sleep(0.1)
            status = window.run_js("""JSON.stringify({
                footer: document.querySelector('#footRight')?.textContent,
                source: document.querySelector('#footLeft')?.textContent,
                counts: Array.from(document.querySelectorAll('.paneHead .count'), el => el.textContent),
                last: document.querySelector('[data-scroll=full] tr[data-pos]:nth-last-child(2)')?.dataset.idx
            })""")
            raise TimeoutError(f"{condition} ({status})")

        wait_for("typeof window.logbatClient?.api === 'function'")
        window.run_js("""void window.logbatClient.api('prefsGet').then(prefs => {
            document.documentElement.dataset.nativePicker = String(prefs.nativePicker);
        })""")
        wait_for("document.documentElement.dataset.nativePicker === 'true'")
        wait_for("""document.querySelectorAll('tr[data-pane=full]').length === 3 &&
            document.querySelector('tr[data-pane=full][data-idx="1"]')
              ?.textContent.includes('网络 timeout')""")
        window.run_js("document.querySelector('[data-do=wrap]').click()")
        wait_for("document.body.classList.contains('wrap')")
        if sys.platform == "darwin":
            from PyObjCTools import AppHelper
            import AppKit
            wait_for("document.body.dataset.desktop === 'mac' && !document.querySelector('.chrome').offsetHeight")

            def check_toolbar():
                toolbar = window.native.toolbar()
                item = next(i for i in toolbar.items() if i.itemIdentifier() == "compact")
                app = AppKit.NSApplication.sharedApplication()
                report["toolbar"] = [str(i.itemIdentifier()) for i in toolbar.items()]
                report["menus"] = app.mainMenu().numberOfItems()
                buttons = [i.view() for i in toolbar.items() if i.itemIdentifier() in
                           ("open", "recent", "capture", "compact", "theme", "settings")]
                report["buttonWidths"] = [b.frame().size.width for b in buttons]
                report["symbols"] = sum(b.image() is not None for b in buttons)
                item.view().performClick_(None)

            AppHelper.callAfter(check_toolbar)
        else:
            if os.name == "nt":
                wait_for("document.body.dataset.desktop === 'windows'")
            window.run_js("document.querySelector('#compact').click()")
        wait_for("document.body.classList.contains('compact')")
        if sys.platform == "darwin":
            if len(report["buttonWidths"]) != 6 or min(report["buttonWidths"]) < 32 or report["symbols"] != 6:
                raise RuntimeError("Missing or compressed toolbar controls")
            if report["menus"] < 9:
                raise RuntimeError("Missing native menus")
        else:
            window.run_js("document.querySelector('[data-menu=视图]').click()")
            wait_for("document.querySelector('#pop [data-do=rotate]') && !document.querySelector('#pop [data-do=detachFull]')")
            window.run_js("document.querySelector('[data-menu=视图]').click()")
        window.run_js("""(() => {
            const input=document.querySelector('input[data-filter="0:pattern"]');
            input.value='timeout';
            input.dispatchEvent(new Event('input',{bubbles:true}));
        })()""")
        wait_for("""document.querySelectorAll('tr[data-pane=filtered]').length === 1 &&
            document.querySelector('tr[data-pane=filtered]').dataset.idx === '1' &&
            document.querySelector('tr[data-pane=filtered]').textContent.includes('网络 timeout')""")
        exercise_tail(window, wait_for, report)
        if getattr(sys, "frozen", False):
            import capture
            program = capture.resolve_adb("adb")
            version = capture.adb("version", program=program)
            if "Android Debug Bridge" not in version or not Path(program).is_absolute():
                raise RuntimeError("Missing packaged adb")
            if os.name == "nt" and Path(program).is_relative_to(Path(sys.executable).parent):
                raise RuntimeError("ADB still holds the portable folder open")
            report["adb"] = version.splitlines()[1]
            report["devices"] = len(capture.devices(program))
            window.run_js("window.logbatClient.nativeCommand('capture')")
            wait_for("document.querySelector('#adbProgram')?.placeholder === '内置 ADB' && "
                     "!document.querySelector('.captureSettings').open && "
                     "!document.querySelector('#liveConfig').dataset.scanning")
        report.update(ok=True, engine=window.run_js("navigator.userAgent"),
                      matched_line=1, raw_count=3, wrap=True, compact=True)
    except Exception as exc:
        report.update(ok=False, error=str(exc))
    finally:
        if window is not None:
            window.destroy()


def run_host():
    from serve import main as serve

    if sys.argv[1:2] != ["--self-test"]:
        serve()
        return 0
    if len(sys.argv) < 3:
        raise SystemExit("--self-test requires a report destination")
    report_path = Path(sys.argv[2])
    del sys.argv[1:3]
    import webview

    result = {"ok": False}
    worker = threading.Thread(target=exercise_window, args=(webview, result), daemon=True)
    worker.start()
    try:
        serve()
        worker.join(timeout=5)
    except Exception as exc:
        import traceback
        result.update(ok=False, error=str(exc), traceback=traceback.format_exc())
    report_path.write_text(json.dumps(result, ensure_ascii=True), encoding="utf-8")
    return 0 if result["ok"] else 1


def verify(args):
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        if args.bundle:
            archive = args.bundle.resolve(strict=True)
            if sys.platform == "darwin":
                subprocess.run(["ditto", "-x", "-k", str(archive), str(work)], check=True)
                launcher = work / "Logbat.app/Contents/MacOS/Logbat"
            elif os.name == "nt":
                with zipfile.ZipFile(archive) as packed:
                    packed.extractall(work)
                launcher = work / "Logbat/Logbat.exe"
            else:
                raise SystemExit("Run the packaged smoke on its macOS or Windows host")
            command = [str(launcher)]
        else:
            command = [sys.executable, str(Path(__file__).resolve())]
        source = work / "设备.log"
        source.write_bytes("alpha\n网络 timeout\nomega\n".encode("utf-8"))
        report = work / "result.json"
        command.extend(["--self-test", str(report), "--desktop",
                        "--profile-dir", str(work / "profile"),
                        "--capture-dir", str(work / "capture"), str(source)])
        if args.bridge:
            command.extend(["--bridge", str(args.bridge.resolve(strict=True))])
        env = os.environ.copy()
        if args.bundle:
            # Exercise real discovery with a dedicated server. Never shut down
            # the user's shared adb service when running the smoke locally.
            with socket.socket() as reserved:
                reserved.bind(("127.0.0.1", 0))
                port = reserved.getsockname()[1]
            env["ADB_SERVER_SOCKET"] = f"tcp:localhost:{port}"
            if os.name == "nt":
                adb = launcher.parent / "_internal/platform-tools/adb.exe"
            else:
                adb = launcher.parent.parent / "Frameworks/platform-tools/adb"
        try:
            proc = subprocess.run(command, cwd=work, timeout=100, env=env)
        finally:
            if args.bundle and adb.is_file():
                subprocess.run([str(adb), "-P", str(port), "kill-server"], cwd=work,
                               timeout=10, capture_output=True)
        if not report.is_file():
            raise SystemExit(f"Desktop launcher exited {proc.returncode} without a test report")
        result = json.loads(report.read_text(encoding="utf-8"))
        print(json.dumps(result, ensure_ascii=True))
        if args.report:
            args.report.write_text(json.dumps(result, ensure_ascii=True, indent=2) + "\n", encoding="utf-8")
        return 0 if proc.returncode == 0 and result.get("ok") is True else 1


if __name__ == "__main__":
    if getattr(sys, "frozen", False) or sys.argv[1:2] == ["--self-test"]:
        sys.exit(run_host())
    parser = argparse.ArgumentParser(description=__doc__)
    host = parser.add_mutually_exclusive_group(required=True)
    host.add_argument("--bundle", type=Path, help="Native release ZIP")
    host.add_argument("bridge", nargs="?", type=Path, help="Rust executable for a source-tree smoke")
    parser.add_argument("--report", type=Path)
    sys.exit(verify(parser.parse_args()))
