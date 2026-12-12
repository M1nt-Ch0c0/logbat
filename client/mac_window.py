"""Cocoa title bar, toolbar and application menu for the macOS bundle."""
import json
import threading

import AppKit as ns
import objc
from PyObjCTools import AppHelper

from desktop import run_command

LOCALIZATION = {"cocoa.menu." + k: v for k, v in {
    "about": "关于", "services": "服务", "hide": "隐藏", "hideOthers": "隐藏其他",
    "showAll": "全部显示", "quit": "退出", "view": "视图", "edit": "编辑",
    "fullscreen": "进入全屏幕", "cut": "剪切", "copy": "复制",
    "paste": "粘贴", "selectAll": "全选",
}.items()}

ACTIONS = {
    "open": ("打开日志", "folder"),
    "recent": ("最近打开", "clock"),
    "capture": ("设备采集", "iphone"),
    "compact": ("紧凑模式", "text.alignleft"),
    "theme": ("深色模式", "moon"),
    "settings": ("外观设置", "slider.horizontal.3"),
}
SPACE = ns.NSToolbarFlexibleSpaceItemIdentifier
ORDER = ["open", "recent", "capture", SPACE, "compact", "theme", "settings"]


class ToolbarDelegate(ns.NSObject, protocols=[objc.protocolNamed("NSToolbarDelegate"), objc.protocolNamed("NSMenuItemValidation")]):
    def toolbarAllowedItemIdentifiers_(self, toolbar):
        return ORDER

    def toolbarDefaultItemIdentifiers_(self, toolbar):
        return ORDER

    def toolbar_itemForItemIdentifier_willBeInsertedIntoToolbar_(self, toolbar, key, inserted):
        if key not in ACTIONS:
            return None
        item = ns.NSToolbarItem.alloc().initWithItemIdentifier_(key)
        item.setTarget_(self)
        item.setAction_("performCommand:")
        item.setAutovalidates_(False)
        self.items[key] = item
        self.setIcon_label_symbol_(item, *ACTIONS[key])
        return item

    @objc.python_method
    def setIcon_label_symbol_(self, item, label, symbol):
        item.setLabel_(label)
        item.setToolTip_(label)
        if hasattr(ns.NSImage, "imageWithSystemSymbolName_accessibilityDescription_"):
            image = ns.NSImage.imageWithSystemSymbolName_accessibilityDescription_(symbol, label)
            if image:
                item.setImage_(image)

    def validateMenuItem_(self, item):
        return item.representedObject() not in self.disabled

    @objc.IBAction
    def performCommand_(self, sender):
        key = sender.itemIdentifier() if isinstance(sender, ns.NSToolbarItem) else sender.representedObject()
        run_command(self.host, str(key))


class MacWindow:
    def __init__(self, window, prefs):
        self.window = window
        self.prefs = prefs
        self.menu_items = {}

    def create_toolbar(self):
        win = self.window.native
        delegate = self.delegate = ToolbarDelegate.alloc().init()
        delegate.host = self.window
        delegate.items = {}
        delegate.disabled = set()
        bar = ns.NSToolbar.alloc().initWithIdentifier_("Logbat")
        bar.setDelegate_(delegate)
        bar.setDisplayMode_(ns.NSToolbarDisplayModeIconOnly)
        win.setToolbar_(bar)
        if hasattr(win, "setToolbarStyle_"):
            win.setToolbarStyle_(ns.NSWindowToolbarStyleUnifiedCompact)
        self._apply(self.prefs)

    def install_menu(self):
        # Keep the WebView menu as a fallback until AppKit has accepted the
        # complete command list, including the standard editing responders.
        menus = json.loads(self.window.run_js("JSON.stringify(window.logbatClient.nativeMenus())"))
        ready = threading.Event()
        AppHelper.callAfter(self._install, menus, ready)
        if ready.wait(8):
            self.window.run_js("window.logbatClient.useNativeChrome('mac')")

    def _install(self, menus, ready):
        main = ns.NSApplication.sharedApplication().mainMenu()
        built = []
        for name, entries in menus.items():
            parent = ns.NSMenuItem.alloc().initWithTitle_action_keyEquivalent_(name, None, "")
            menu = ns.NSMenu.alloc().initWithTitle_(name)
            parent.setSubmenu_(menu)
            built.append(parent)
            if name == "编辑":
                for title, action, key in [("剪切", "cut:", "x"), ("复制", "copy:", "c"),
                                           ("粘贴", "paste:", "v"), ("全选", "selectAll:", "a")]:
                    menu.addItemWithTitle_action_keyEquivalent_(title, action, key)
                menu.addItem_(ns.NSMenuItem.separatorItem())
            for label, cmd, _, *shortcut in entries:
                if cmd == "detachFull":
                    continue
                key = shortcut[0].split("+")[-1].lower() if shortcut else ""
                # Keep Cmd+C in the responder chain so text inputs still work.
                key = key if len(key) == 1 and cmd != "copy" else ""
                item = menu.addItemWithTitle_action_keyEquivalent_(label, "performCommand:", key)
                if key and shortcut[0].startswith("Shift+"):
                    item.setKeyEquivalentModifierMask_(ns.NSEventModifierFlagCommand | ns.NSEventModifierFlagShift)
                item.setRepresentedObject_(cmd)
                item.setTarget_(self.delegate)
                self.menu_items[cmd] = item
            if name == "视图":
                menu.addItem_(ns.NSMenuItem.separatorItem())
                full = menu.addItemWithTitle_action_keyEquivalent_("进入全屏幕", "toggleFullScreen:", "f")
                full.setKeyEquivalentModifierMask_(ns.NSEventModifierFlagCommand | ns.NSEventModifierFlagControl)
        # Preserve the application menu and its standard Quit/Hide actions.
        while main.numberOfItems() > 1:
            main.removeItemAtIndex_(1)
        for parent in built:
            main.addItem_(parent)
        if len(self.delegate.items) == len(ACTIONS):
            ready.set()

    def update_chrome(self, state):
        AppHelper.callAfter(self._apply, state)

    def _apply(self, state):
        dark = bool(state.get("dark"))
        name = ns.NSAppearanceNameDarkAqua if dark else ns.NSAppearanceNameAqua
        win = self.window.native
        win.setAppearance_(ns.NSAppearance.appearanceNamed_(name))
        win.setTitle_(state.get("title") or "Logbat")
        for key, label, symbol in [
            ("theme", "浅色模式" if dark else "深色模式", "sun.max" if dark else "moon"),
            ("compact", "标准模式" if state.get("compact") else "紧凑模式",
             "text.justify" if state.get("compact") else "text.alignleft"),
        ]:
            if key in self.delegate.items:
                self.delegate.setIcon_label_symbol_(self.delegate.items[key], label, symbol)
        for item in self.delegate.items.values():
            item.setEnabled_(not state.get("modal"))
        self.delegate.disabled = set(state.get("disabled", []))
