"""Open a second real file by interacting with the on-screen Linux Qt file chooser."""
import argparse
import json
from pathlib import Path
import sys
import tempfile
import threading
import time

from PyQt6 import QtCore, QtTest, QtWidgets
import webview

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "client"))
import serve


class ChooseFile(QtCore.QObject):
    """Qt calls the slot on the GUI thread while the actual modal dialog is open."""

    def __init__(self, path):
        super().__init__()
        self.path = str(path)
        self.accepted = False

    @QtCore.pyqtSlot()
    def choose(self):
        dialog = QtWidgets.QApplication.activeModalWidget()
        if not isinstance(dialog, QtWidgets.QFileDialog) or not dialog.isVisible():
            return
        field = dialog.findChild(QtWidgets.QLineEdit, "fileNameEdit")
        if field is not None:
            field.setFocus()
            field.selectAll()
            QtTest.QTest.keyClicks(field, self.path)
            QtTest.QTest.keyClick(field, QtCore.Qt.Key.Key_Return)
            self.accepted = True


def wait(check, message):
    deadline = time.monotonic() + 35
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(0.1)
    raise TimeoutError(message)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bridge", type=Path, default=ROOT / "target/release/logbat-bridge")
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    bridge = args.bridge.resolve(strict=True)
    result = {"ok": False}
    with tempfile.TemporaryDirectory() as directory:
        work = Path(directory)
        first = work / "first.log"
        first.write_bytes(b"initial\n")
        second = work / "picker.log"
        content = "alpha\n网络 timeout\nomega\n"
        second.write_bytes(content.encode("utf-8"))
        sys.argv = ["serve.py", "--desktop", "--bridge", str(bridge), "--profile-dir",
                    str(work / "profile"), "--capture-dir", str(work / "captures"), str(first)]

        def exercise():
            window = None
            try:
                wait(lambda: webview.windows, "startup")
                window = webview.windows[0]

                def dom(expression):
                    return window.run_js(f"({expression}) ? 'ready' : 'waiting'") == "ready"

                wait(lambda: dom("document.querySelector('tr[data-pane=full]')?.textContent.includes('initial')"),
                     "initial file")
                chooser = ChooseFile(second)
                chooser.moveToThread(QtWidgets.QApplication.instance().thread())
                window.run_js("document.querySelector('[data-do=open]').click()")

                def choose():
                    QtCore.QMetaObject.invokeMethod(chooser, "choose", QtCore.Qt.ConnectionType.BlockingQueuedConnection)
                    return chooser.accepted

                wait(choose, "visible QFileDialog with filename field")
                wait(lambda: dom("""document.querySelectorAll('tr[data-pane=full]').length === 3 &&
                    document.querySelector('tr[data-pane=full][data-idx="1"]')?.textContent.includes('网络 timeout')"""),
                     "selected file's real rows")
                window.run_js("""void window.logbatClient.api('nativeRecent').then(result => {
                    document.documentElement.dataset.pickerRecent = result.files[0]?.path;
                })""")
                wait(lambda: dom("document.documentElement.dataset.pickerRecent === " + json.dumps(str(second))),
                     "recent item with the actual selected native path")
                result.update(ok=True, picker="Qt QFileDialog", input_bytes=len(content.encode("utf-8")),
                              rows=3, verified_row=1, native_recent=True, engine=window.run_js("navigator.userAgent"))
            except Exception as exc:
                result["error"] = str(exc)
            finally:
                if window is not None:
                    window.destroy()

        worker = threading.Thread(target=exercise, daemon=True)
        worker.start()
        serve.main()
        worker.join(timeout=5)
    args.report.write_text(json.dumps(result, ensure_ascii=True, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(result, ensure_ascii=True))
    return 0 if result["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
