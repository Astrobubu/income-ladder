import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import config
import detector

D = config.DEFAULTS


def find(holders, titles=None):
    return detector.find_meetings(holders, titles or {}, D["meeting_apps"], D["browser_apps"], D["meeting_sites"])


class DesktopTest(unittest.TestCase):
    def test_meeting_apps_count(self):
        self.assertEqual(find(["Zoom.exe"]), [("Zoom", "zoom.exe")])
        self.assertEqual(find(["ms-teams.exe"]), [("Teams", "ms-teams.exe")])
        self.assertEqual(find(["MSTeams"]), [("Teams", "msteams")])  # packaged: MSTeams_8wekyb3d8bbwe
        self.assertEqual(find(["Slack.exe"]), [("Slack", "slack.exe")])
        self.assertEqual(find(["microsoft.skypeapp"]), [("Skype", "microsoft.skypeapp")])
        self.assertEqual(find(["CiscoCollabHost.exe"]), [("Webex", "ciscocollabhost.exe")])

    def test_other_apps_never_count(self):
        for name in ("Grok Bot.exe", "Voice to Text.exe", "Wispr Flow.exe", "Discord.exe", "Claude", "OpenAI.Codex",
                     "Loom.exe", "Telegram.exe", "python.exe", "game.exe"):
            self.assertEqual(find([name]), [], name)

    def test_mixed_holders(self):
        self.assertEqual(find(["Grok Bot.exe", "Zoom.exe", "Discord.exe"]), [("Zoom", "zoom.exe")])

    def test_zoom_and_cpthost_share_a_name(self):
        self.assertEqual([n for n, _ in find(["Zoom.exe", "CptHost.exe"])], ["Zoom", "Zoom"])

    def test_user_config_keys_are_case_insensitive(self):
        got = detector.find_meetings(["Foo.EXE"], {}, {"FOO.exe": "Foo"}, [], [])
        self.assertEqual(got, [("Foo", "foo.exe")])


class BrowserTest(unittest.TestCase):
    def chrome(self, *titles):
        return find(["chrome.exe"], {"chrome.exe": list(titles)})

    def test_meeting_titles_count(self):
        self.assertEqual(self.chrome("Meet - abc-defg-hij - Google Chrome"), [("Google Meet", "chrome.exe")])
        self.assertEqual(self.chrome("abc-defg-hij - Google Chrome"), [("Google Meet", "chrome.exe")])
        self.assertEqual(self.chrome("Zoom Meeting - Google Chrome"), [("Zoom (web)", "chrome.exe")])
        self.assertEqual(find(["msedge.exe"], {"msedge.exe": ["Chat | Microsoft Teams - Microsoft Edge"]}),
                         [("Teams (web)", "msedge.exe")])
        self.assertEqual(self.chrome("Standup | Webex - Google Chrome"), [("Webex (web)", "chrome.exe")])
        self.assertEqual(self.chrome("Jitsi Meet"), [("Jitsi", "chrome.exe")])
        self.assertEqual(self.chrome("Whereby | Room"), [("Whereby", "chrome.exe")])

    def test_other_titles_do_not_count(self):
        self.assertEqual(self.chrome("Grok - Google Chrome", "YouTube - Google Chrome", "Inbox - Gmail"), [])
        self.assertEqual(self.chrome("Meeting notes - Google Chrome"), [])  # ^Meet needs a word boundary
        self.assertEqual(self.chrome("How to use Zoom - YouTube - Google Chrome"), [])  # Zoom must lead the title

    def test_title_case_insensitive(self):
        self.assertEqual(self.chrome("ZOOM meeting - Google Chrome"), [("Zoom (web)", "chrome.exe")])

    def test_browser_without_title_match_is_not_a_meeting(self):
        self.assertEqual(find(["chrome.exe"], {}), [])
        self.assertEqual(find(["chrome.exe"], {"chrome.exe": []}), [])

    def test_titles_of_a_browser_not_holding_the_mic_are_ignored(self):
        got = find(["msedge.exe"], {"chrome.exe": ["Meet - abc-defg-hij - Google Chrome"]})
        self.assertEqual(got, [])

    def test_unknown_browser_is_not_a_browser(self):
        self.assertEqual(find(["notabrowser.exe"], {"notabrowser.exe": ["Zoom"]}), [])

    def test_two_sites_and_dedupe(self):
        got = self.chrome("Meet - abc-defg-hij - Google Chrome", "Zoom Meeting", "Meet - abc-defg-hij")
        self.assertEqual(got, [("Google Meet", "chrome.exe"), ("Zoom (web)", "chrome.exe")])

    def test_bad_regex_is_skipped(self):
        got = detector.find_meetings(["chrome.exe"], {"chrome.exe": ["Zoom"]}, {}, ["chrome.exe"],
                                     [["(", "Broken"], ["Zoom", "Zoom (web)"]])
        self.assertEqual(got, [("Zoom (web)", "chrome.exe")])


class KeepAliveTest(unittest.TestCase):
    def test_tab_switch_keeps_the_recording(self):
        keep = {"chrome.exe"}
        started = find(["chrome.exe"], {"chrome.exe": ["Meet - abc-defg-hij - Google Chrome"]})
        self.assertTrue(detector.call_active(started, {"chrome.exe"}, keep))
        # user switches to another tab: the title stops matching, Chrome still holds the mic
        switched = find(["chrome.exe"], {"chrome.exe": ["YouTube - Google Chrome"]})
        self.assertEqual(switched, [])
        self.assertTrue(detector.call_active(switched, {"chrome.exe"}, keep))

    def test_ends_when_the_browser_lets_go(self):
        self.assertFalse(detector.call_active([], set(), {"chrome.exe"}))
        self.assertFalse(detector.call_active([], {"discord.exe"}, {"chrome.exe"}))

    def test_nothing_to_keep(self):
        self.assertFalse(detector.call_active([], {"chrome.exe"}, set()))

    def test_a_meeting_alone_is_enough(self):
        self.assertTrue(detector.call_active([("Zoom", "zoom.exe")], {"zoom.exe"}, set()))


class DefaultsTest(unittest.TestCase):
    def test_default_sites_compile(self):
        import re
        for pattern, name in D["meeting_sites"]:
            re.compile(pattern)
            self.assertTrue(name)


if __name__ == "__main__":
    unittest.main()
