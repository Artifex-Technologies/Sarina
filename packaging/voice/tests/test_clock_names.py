"""The names a recording holds in place of what the clock put into a program's output (parity.clock_by_name). No program is
run and nothing is recorded: these are the harness's own. A recording must read the same at whatever hour its test runs,
also in the first hours of a day and on the first day of a month or a year."""
import datetime
import unittest

from parity import clock_by_name


def at(text):
    return datetime.datetime.strptime(text, "%Y-%m-%d %H:%M:%S")


def named(text, now):
    now = at(now)
    return clock_by_name(text, now.date(), now)


class ClockNames(unittest.TestCase):

    def test_a_look_back_of_hours_has_one_name_at_every_hour(self):
        # the check-up asks for the crashes of the last two hours: at noon that moment is today, at 01:30 it was yesterday
        for now, since in (("2026-12-09 13:30:00", "2026-12-09 11:30:00"), ("2026-12-09 01:30:00", "2026-12-08 23:30:00"),
                           ("2027-01-01 00:00:05", "2026-12-31 22:00:05"), ("2028-03-01 01:59:59", "2028-02-29 23:59:59")):
            self.assertEqual(named("--since=%s" % since, now), "--since={2 HOURS AGO}", now)
        # the program reads the clock after the run's start
        self.assertEqual(named("--since=2026-12-09 11:30:40", "2026-12-09 13:30:00"), "--since={2 HOURS AGO}")
        self.assertEqual(named("--since=2026-12-08 01:00:00", "2026-12-09 00:00:00"), "--since={23 HOURS AGO}")
        # another look-back is another name: a program that looks back three hours does not pass for one that looks back two
        self.assertEqual(named("--since=2026-12-09 10:30:00", "2026-12-09 13:30:00"), "--since={3 HOURS AGO}")

    def test_this_moment_and_a_day_ago_keep_the_days_name(self):
        now = "2026-12-09 13:30:00"
        self.assertEqual(named("- 2026-12-09 13:30:02 done", now), "- {DAY} {HH:MM:SS} done")
        self.assertEqual(named("- 2026-12-09 13:31 | they said", now), "- {DAY} {HH:MM} | they said")
        self.assertEqual(named("--since=2026-12-08 13:30:01", now), "--since={DAY-1} {HH:MM:SS}")
        self.assertEqual(named("Daily/2026-12-08.md and Talks/2026-12.md", now), "Daily/{DAY-1}.md and Talks/{MONTH}.md")
        # half an hour ago is no whole hour, and a moment still to come is no look-back
        self.assertEqual(named("2026-12-09 13:00:00", now), "{DAY} {HH:MM:SS}")
        self.assertEqual(named("2026-12-09 15:30:00", now), "{DAY} {HH:MM:SS}")

    def test_the_tests_own_dates_stay(self):
        now = "2026-12-09 13:30:00"
        for text in ("--since=2026-11-09 08:00:00", "- 2026-10-22 09:09 | they said: a printer joke", "Jokes/2026-11.md",
                     "last 2026-11-08.", "2026-13-45 99:99:99"):
            self.assertEqual(named(text, now), text)

    def test_the_first_day_of_a_year(self):
        now = "2027-01-01 00:00:05"
        self.assertEqual(named("Daily/2026-12-31.md", now), "Daily/{DAY-1}.md")
        self.assertEqual(named("Talks/2027-01.md: - 2027-01-01 00:00 | hello", now), "Talks/{MONTH}.md: - {DAY} {HH:MM} | hello")
        self.assertEqual(named("It is Friday late at night, 00:00.", now), "It is {WEEKDAY} {DAYPART}, {HH:MM}.")


if __name__ == "__main__":
    unittest.main()
