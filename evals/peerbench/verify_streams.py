"""Hidden in-memory stream checks; run only in the grading container."""

import gzip
import http.client
import io
import signal
import sys
import unittest
import zlib
from pathlib import Path

sys.path.insert(0, str(Path.cwd() / 'src'))
from urllib3.response import DeflateDecoder, GzipDecoder, HTTPResponse

A = b'alpha-' * 2048
B = b'bravo-' * 1257
WIRE = gzip.compress(A) + gzip.compress(B)


def response():
    return HTTPResponse(
        body=io.BytesIO(WIRE), headers={'Content-Encoding': 'gzip'}, preload_content=False
    )


def chunked():
    # Exercise the production http.client chunk framing without using a network socket.
    parts = WIRE[:7], WIRE[7:71], WIRE[71:]
    data = b''.join(b'%x\r\n' % len(part) + part + b'\r\n' for part in parts)
    headers = b'HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Encoding: gzip\r\n\r\n'

    class Socket:
        def makefile(self, *_):
            return io.BytesIO(headers + data + b'0\r\nX-End: yes\r\n\r\n')

    raw = http.client.HTTPResponse(Socket(), method='GET')
    raw.begin()
    return HTTPResponse(
        body=raw, headers=dict(raw.headers), original_response=raw, preload_content=False
    )


class Streaming(unittest.TestCase):
    def setUp(self):
        # Incorrect tail handling can spin. Fail just that case, not the entire run.
        def timeout(*_):
            self.fail('stream made no progress within four seconds')

        signal.signal(signal.SIGALRM, timeout)
        signal.alarm(4)
        self.addCleanup(signal.alarm, 0)

    def test_codecs(self):
        compressed = zlib.compress(A + B)
        for decoder, data in [
            (GzipDecoder(), WIRE),
            (DeflateDecoder(), compressed),
            (DeflateDecoder(), compressed[2:-4]),
        ]:
            with self.subTest(codec=type(decoder).__name__, length=len(data)):
                self.assertEqual(decoder.decompress(data[:17], max_length=0), b'')
                self.assertTrue(decoder.has_unconsumed_tail)
                output = bytearray()
                for block in [data[17:50], data[50:]]:
                    part = decoder.decompress(block, max_length=19)
                    self.assertLessEqual(len(part), 19)
                    output.extend(part)
                while decoder.has_unconsumed_tail:
                    part = decoder.decompress(b'', max_length=19)
                    self.assertLessEqual(len(part), 19)
                    output.extend(part)
                output.extend(decoder.flush())
                self.assertEqual(bytes(output), A + B)

    def test_reads(self):
        r = response()
        prefix = r.read(40)
        pos = r.tell()
        self.assertEqual(r.read(0), b'')
        with self.assertRaises(RuntimeError):
            r.read(3, decode_content=False)
        self.assertEqual(r.tell(), pos)
        self.assertEqual(prefix + r.read(None, cache_content=True), A + B)
        self.assertIsNone(r._body)
        pristine = response()
        self.assertEqual(pristine.data, A + B)
        self.assertEqual(pristine.data, A + B)

    def test_stream(self):
        r = chunked()
        self.assertIsNone(next(r.read_chunked(0), None))
        parts = list(r.stream(amt=29, decode_content=True))
        self.assertTrue(all(0 < len(p) <= 29 for p in parts))
        self.assertEqual(b''.join(parts), A + B)
        self.assertTrue(r.closed)

    def test_integration(self):
        r = response()
        first = r.read(57)
        self.assertEqual(first, A[:57])
        # A sized read must not eagerly buffer a whole inflated member.
        self.assertLessEqual(len(r._decoded_buffer), 57)
        more = r.read1(9)
        self.assertTrue(0 < len(more) <= 9)
        buf = bytearray(12)
        self.assertEqual(r.readinto(buf), 12)
        parts = list(r.stream(amt=31))
        self.assertTrue(all(0 < len(p) <= 31 for p in parts))
        self.assertEqual(first + more + buf + b''.join(parts), A + B)
        self.assertFalse(r.read(-1))
        self.assertIsNone(r._body)


if __name__ == '__main__':
    unittest.main(verbosity=2)
