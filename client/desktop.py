"""Adapt the desktop chrome without replacing native window controls."""
import json
import sys
import threading


def attach(window, workspace):
    prefs = workspace.profile.get("prefs").get("prefs") or {}
    if sys.platform == "darwin":
        from mac_window import MacWindow
        chrome = MacWindow(window, prefs)
        window.events.before_show += chrome.create_toolbar
        window.events.loaded += chrome.install_menu
        def update_chrome(state):
            chrome.update_chrome(state)

        window.expose(update_chrome)
    elif sys.platform == "win32":
        import ctypes

        def update_chrome(state):
            dark = bool(state.get("dark"))
            hwnd = ctypes.c_void_p(window.native.Handle.ToInt64())
            # Immersive dark mode, caption and text COLORREF. Older Windows
            # versions ignore unsupported attributes and keep the native frame.
            for key, value in [(20, int(dark)), (35, 0x211C14 if dark else 0xF9F8F5),
                               (36, 0xEDEBE1 if dark else 0x3C3320)]:
                ctypes.windll.dwmapi.DwmSetWindowAttribute(
                    hwnd, key, ctypes.byref(ctypes.c_int(value)), 4)

        window.events.before_show += lambda: update_chrome(prefs)
        window.expose(update_chrome)
        window.events.loaded += lambda: window.run_js("window.logbatClient.useNativeChrome('windows')")


def run_command(window, name):
    # run_js schedules work on the main thread and waits for WebKit.
    script = f"window.logbatClient.nativeCommand({json.dumps(name)})"
    threading.Thread(target=window.run_js, args=(script,), daemon=True).start()
