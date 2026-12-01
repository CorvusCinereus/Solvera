import io
import json
import unittest

from solvera_memory.cli import serve


class ProtocolTests(unittest.TestCase):
    def test_errors_do_not_stop_following_requests_or_echo_input(self):
        secret = "DO-NOT-ECHO-SENSITIVE-CONTENT"
        valid = {"version": 1, "request_id": "next", "operation": "analyze", "text": "Python 后端开发"}
        source = io.StringIO('invalid-' + secret + '\n' + json.dumps(valid) + '\n')
        target = io.StringIO()
        serve(source, target)
        self.assertNotIn(secret, target.getvalue())
        lines = [json.loads(line) for line in target.getvalue().splitlines()]
        self.assertEqual(len(lines), 2)
        self.assertFalse(lines[0]["ok"])
        self.assertTrue(lines[1]["ok"])

    def test_strict_json_disallows_nan_and_duplicate_keys(self):
        source = io.StringIO('{"value":NaN}\n{"version":1,"version":2}\n')
        target = io.StringIO()
        serve(source, target)
        self.assertTrue(all(not json.loads(line)["ok"] for line in target.getvalue().splitlines()))


if __name__ == "__main__":
    unittest.main()
