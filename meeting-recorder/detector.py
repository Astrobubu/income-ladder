"""Detects meetings in progress.

Windows records mic access per app under CapabilityAccessManager. An app that is
using the mic has LastUsedTimeStop == 0. Lots of apps use the mic that are not
meetings (dictation, bots, games), so a holder only counts as a meeting when it is
a known meeting app, or a browser with a meeting site in one of its window titles.
"""
import ctypes
import re
import winreg
from ctypes import wintypes

import psutil

_BASE = r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone"


def _in_use(key):
    try:
        start, _ = winreg.QueryValueEx(key, "LastUsedTimeStart")
        stop, _ = winreg.QueryValueEx(key, "LastUsedTimeStop")
    except OSError:
        return False
    return start != 0 and stop == 0


def _friendly(name):
    # NonPackaged keys look like C:#Program Files#Zoom#bin#Zoom.exe
    return name.replace("#", "\\").rsplit("\\", 1)[-1]


def apps_using_mic(ignore=()):
    ignore = {i.lower() for i in ignore}
    found = []
    try:
        root = winreg.OpenKey(winreg.HKEY_CURRENT_USER, _BASE)
    except OSError:
        return found
    with root:
        for i in range(winreg.QueryInfoKey(root)[0]):
            name = winreg.EnumKey(root, i)
            if name == "NonPackaged":
                with winreg.OpenKey(root, name) as np_key:
                    for j in range(winreg.QueryInfoKey(np_key)[0]):
                        sub = winreg.EnumKey(np_key, j)
                        with winreg.OpenKey(np_key, sub) as k:
                            if _in_use(k) and _friendly(sub).lower() not in ignore:
                                found.append(_friendly(sub))
            else:
                with winreg.OpenKey(root, name) as k:
                    if _in_use(k) and name.lower() not in ignore:
                        found.append(name.split("_")[0])
    return found


def browser_titles(browsers):
    """{browser exe (lowercase): [visible top-level window titles]}."""
    browsers = {b.lower() for b in browsers}
    user32 = ctypes.windll.user32
    names = {}
    out = {}

    def cb(hwnd, _):
        if not user32.IsWindowVisible(hwnd):
            return True
        n = user32.GetWindowTextLengthW(hwnd)
        if n:
            buf = ctypes.create_unicode_buffer(n + 1)
            user32.GetWindowTextW(hwnd, buf, n + 1)
            pid = wintypes.DWORD()
            user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            if pid.value not in names:
                try:
                    names[pid.value] = psutil.Process(pid.value).name().lower()
                except psutil.Error:
                    names[pid.value] = ""
            if names[pid.value] in browsers:
                out.setdefault(names[pid.value], []).append(buf.value)
        return True

    proto = ctypes.WINFUNCTYPE(ctypes.c_bool, wintypes.HWND, wintypes.LPARAM)
    user32.EnumWindows(proto(cb), 0)
    return out


def find_meetings(holders, titles, meeting_apps, browser_apps, meeting_sites):
    """Which of the apps holding the mic are in a meeting.

    holders: names from apps_using_mic. titles: browser_titles() result.
    Returns sorted unique [(display name, holder name lowercase)].
    """
    sites = []
    for pattern, name in meeting_sites:
        try:
            sites.append((re.compile(pattern, re.IGNORECASE), name))
        except re.error:
            continue
    apps = {k.lower(): v for k, v in meeting_apps.items()}
    browsers = {b.lower() for b in browser_apps}
    found = set()
    for holder in holders:
        key = holder.lower()
        if key in apps:
            found.add((apps[key], key))
        elif key in browsers:
            for title in titles.get(key, []):
                for rx, name in sites:
                    if rx.search(title):
                        found.add((name, key))
    return sorted(found)


def call_active(meetings, held, keep):
    """A meeting is on, or an app that started the recording still holds the mic (tab switched away)."""
    return bool(meetings) or any(k in held for k in keep)


def detect(cfg):
    """Read the real mic holders and window titles. Returns (meetings, held names lowercase)."""
    holders = apps_using_mic(cfg["ignore_apps"])
    held = {h.lower() for h in holders}
    titles = browser_titles(cfg["browser_apps"]) if held & {b.lower() for b in cfg["browser_apps"]} else {}
    return find_meetings(holders, titles, cfg["meeting_apps"], cfg["browser_apps"], cfg["meeting_sites"]), held
