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
    "recent": ("最近打开", "clock.arrow.circlepath"),
    "capture": ("设备采集", "iphone"),
    "compact": ("紧凑模式", "arrow.up.and.down.text.horizontal"),
    "theme": ("深色模式", "moon"),
    "settings": ("外观设置", "slider.horizontal.3"),
}
SPACE = ns.NSToolbarFlexibleSpaceItemIdentifier
GAP = ns.NSToolbarSpaceItemIdentifier
ORDER = ["brand", GAP, "open", "recent", "capture", SPACE, "compact", "theme", "settings"]


def tint(dark, accent=False):
    if accent:
        rgb = (0.48, 0.83, 0.75) if dark else (0.10, 0.47, 0.43)
    else:
        rgb = (0.72, 0.79, 0.82) if dark else (0.28, 0.37, 0.41)
    return ns.NSColor.colorWithSRGBRed_green_blue_alpha_(*rgb, 1)


def fixed_size(view, width, height):
    view.widthAnchor().constraintEqualToConstant_(width).setActive_(True)
    view.heightAnchor().constraintEqualToConstant_(height).setActive_(True)


def brand_view():
    view = ns.NSView.alloc().initWithFrame_(ns.NSMakeRect(0, 0, 98, 28))
    fixed_size(view, 98, 28)
    mark = ns.NSImageView.alloc().initWithFrame_(ns.NSMakeRect(0, 0, 28, 28))
    mark.setImage_(ns.NSApplication.sharedApplication().applicationIconImage())
    view.addSubview_(mark)
    name = ns.NSTextField.labelWithString_("Logbat")
    name.setFont_(ns.NSFont.systemFontOfSize_weight_(14, ns.NSFontWeightSemibold))
    name.setFrame_(ns.NSMakeRect(31, 5, 64, 19))
    view.addSubview_(name)
    return view


# Use AppKit's selector metadata. Explicit protocol conformance compares
# arm64 C bool and PyObjC's normalized BOOL encoding as different types.
class ToolbarDelegate(ns.NSObject):
    def toolbarAllowedItemIdentifiers_(self, toolbar):
        return ORDER

    def toolbarDefaultItemIdentifiers_(self, toolbar):
        return ORDER

    def toolbar_itemForItemIdentifier_willBeInsertedIntoToolbar_(self, toolbar, key, inserted):
        if key not in ACTIONS and key != "brand":
            return None
        item = ns.NSToolbarItem.alloc().initWithItemIdentifier_(key)
        if key == "brand":
            item.setView_(brand_view())
            item.setLabel_("Logbat")
            return item
        # A custom AppKit button gives every symbol the same optical size
        # and hit target, even in unified compact toolbars.
        button = ns.NSButton.alloc().initWithFrame_(ns.NSMakeRect(0, 0, 34, 28))
        fixed_size(button, 34, 28)
        button.setIdentifier_(key)
        button.setTitle_("")
        button.setBezelStyle_(ns.NSBezelStyleTexturedRounded)
        button.setShowsBorderOnlyWhileMouseInside_(True)
        button.setImagePosition_(ns.NSImageOnly)
        button.setTarget_(self)
        button.setAction_("performCommand:")
        item.setView_(button)
        item.setTarget_(self)
        item.setAction_("performCommand:")
        item.setAutovalidates_(False)
        self.items[key] = item
        self.set_icon(item, *ACTIONS[key])
        return item

    @objc.python_method
    def set_icon(self, item, label, symbol):
        item.setLabel_(label)
        item.setToolTip_(label)
        button = item.view()
        button.setToolTip_(label)
        button.setAccessibilityLabel_(label)
        button.setContentTintColor_(tint(self.dark, item.itemIdentifier() == "open" or
                                          (item.itemIdentifier() == "compact" and self.compact)))
        image = None
        if hasattr(ns.NSImage, "imageWithSystemSymbolName_accessibilityDescription_"):
            get_symbol = ns.NSImage.imageWithSystemSymbolName_accessibilityDescription_
            image = get_symbol(symbol, label) or get_symbol(ACTIONS[item.itemIdentifier()][1], label)
            if image is None:
                image = get_symbol("text.alignleft", label)
        if image:
            config = ns.NSImageSymbolConfiguration.configurationWithPointSize_weight_(14, ns.NSFontWeightMedium)
            button.setImage_(image.imageWithSymbolConfiguration_(config))
        else:
            button.setImagePosition_(ns.NSNoImage)
            button.setTitle_(label[:2])

    def validateMenuItem_(self, item):
        return item.representedObject() not in self.disabled

    @objc.IBAction
    def performCommand_(self, sender):
        if isinstance(sender, ns.NSButton):
            key = sender.identifier()
        elif isinstance(sender, ns.NSToolbarItem):
            key = sender.itemIdentifier()
        else:
            key = sender.representedObject()
        run_command(self.host, str(key))


class MacWindow:
    def __init__(self, window, prefs):
        self.window = window
        self.prefs = prefs


    def create_toolbar(self):
        win = self.window.native
        delegate = self.delegate = ToolbarDelegate.alloc().init()
        delegate.host = self.window
        delegate.items = {}
        delegate.disabled = set()
        delegate.dark = bool(self.prefs.get("dark"))
        delegate.compact = bool(self.prefs.get("compact"))
        bar = ns.NSToolbar.alloc().initWithIdentifier_("Logbat")
        bar.setDelegate_(delegate)
        bar.setDisplayMode_(ns.NSToolbarDisplayModeIconOnly)
        win.setTitleVisibility_(ns.NSWindowTitleHidden)
        win.setTitlebarAppearsTransparent_(True)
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
        rgb = (0.09, 0.14, 0.16) if dark else (0.93, 0.97, 0.96)
        win.setBackgroundColor_(ns.NSColor.colorWithSRGBRed_green_blue_alpha_(*rgb, 1))
        self.delegate.dark = dark
        self.delegate.compact = bool(state.get("compact"))
        for key, item in self.delegate.items.items():
            label, symbol = ACTIONS[key]
            if key == "theme" and dark:
                label, symbol = "浅色模式", "sun.max"
            if key == "compact" and self.delegate.compact:
                label, symbol = "标准模式", "text.justify"
            self.delegate.set_icon(item, label, symbol)
            item.setEnabled_(not state.get("modal"))
            item.view().setEnabled_(not state.get("modal"))
        self.delegate.disabled = set(state.get("disabled", []))
