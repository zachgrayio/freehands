"""Run outside the checkout in a fresh interpreter. Only use trusted code on the host."""

import json
import sys
import unittest
from email.utils import formatdate
from pathlib import Path
from unittest.mock import patch

# Do not silently grade a globally installed urllib3.
sys.path.insert(0, str(Path.cwd() / 'src'))
from urllib3.exceptions import InvalidHeader
from urllib3.response import HTTPResponse
from urllib3.util.retry import Retry


def response(value):
    return HTTPResponse(status=503, headers={'Retry-After': value})


def policy(**options):
    # Two failures give a four-second backoff, independent of Retry-After.
    return Retry(backoff_factor=2, **options).increment().increment().new()


class Checks(unittest.TestCase):
    def setUp(self):
        self.events = []
        self.enterContext(patch('time.sleep', lambda delay: self.events.append(('default', delay))))

    def wait(self, delay):
        self.events.append(('custom', delay))

    def notify(self, delay, source):
        self.events.append((source, delay))

    def baseline(self):
        r = policy()
        self.assertFalse(r.sleep_for_retry(response('0')))
        self.assertTrue(r.sleep_for_retry(response('7')))
        r.sleep(response('0'))
        r.new(respect_retry_after_header=False).sleep(response('10'))
        Retry().sleep()
        self.assertEqual(self.events, [('default', 7), ('default', 4), ('default', 4)])
        with self.assertRaises(InvalidHeader):
            r.parse_retry_after('bogus')

    def cap(self):
        for limit in (0, -1):
            with self.assertRaises(ValueError):
                Retry(retry_after_max=limit)
        r = policy(retry_after_max=2.5)
        self.assertEqual(r.parse_retry_after('8'), 2.5)
        self.assertEqual(r.parse_retry_after('1'), 1)
        with patch('time.time', return_value=1000):
            self.assertEqual(r.parse_retry_after(formatdate(1010, usegmt=True)), 2.5)
            self.assertEqual(r.parse_retry_after(formatdate(990, usegmt=True)), 0)
        with self.assertRaises(InvalidHeader):
            r.parse_retry_after('not a date')
        r.sleep(response('9'))
        r.sleep()
        r.new(retry_after_max=None).sleep(response('9'))
        self.assertEqual(self.events, [('default', 2.5), ('default', 4), ('default', 9)])

    def sleeper(self):
        r = policy(sleep_func=self.wait)
        r.sleep()
        self.assertTrue(r.sleep_for_retry(response('7')))
        r.new(sleep_func=None).sleep(response('6'))
        Retry(sleep_func=self.wait).sleep(response('0'))
        self.assertEqual(self.events, [('custom', 4), ('custom', 7), ('default', 6)])

    def observer(self):
        r = policy(on_sleep=self.notify)
        r.sleep_for_retry(response('7'))
        r.sleep(response('0'))
        r.new(on_sleep=None).sleep()
        Retry(on_sleep=self.notify).sleep(response('0'))

        def stop(delay, source):
            raise RuntimeError('cancelled')

        with self.assertRaisesRegex(RuntimeError, 'cancelled'):
            r.new(on_sleep=stop).sleep()
        self.assertEqual(
            self.events,
            [('retry-after', 7), ('default', 7), ('backoff', 4), ('default', 4), ('default', 4)],
        )

    def integration(self):
        r = policy(retry_after_max=2, sleep_func=self.wait, on_sleep=self.notify)
        r.sleep(response('90'))
        r.new(respect_retry_after_header=False).sleep(response('90'))
        r.new(retry_after_max=1).sleep_for_retry(response('5'))
        self.assertEqual(
            self.events,
            [
                ('retry-after', 2),
                ('custom', 2),
                ('backoff', 4),
                ('custom', 4),
                ('retry-after', 1),
                ('custom', 1),
            ],
        )


if __name__ == '__main__':
    scores = {}
    for name in ('baseline', 'cap', 'sleeper', 'observer', 'integration'):
        result = Checks(name).run()
        scores[name] = result.wasSuccessful()
        for _, message in result.errors + result.failures:
            print(message, file=sys.stderr)
    print(json.dumps(scores))
    sys.exit(0 if all(scores.values()) else 1)
