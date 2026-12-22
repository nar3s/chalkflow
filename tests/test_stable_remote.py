import sys
import threading
import unittest
from queue import SimpleQueue
from unittest.mock import Mock, patch

import stable_remote as stable


class FixedAddressTests(unittest.TestCase):
    def test_windows_credential_format(self):
        # CredWrite accepts text, CredRead returns a UTF-16 byte buffer.
        with patch.object(stable.win32cred, "CredWrite") as write:
            stable.save_secret("test", "sample-token")
            self.assertEqual(write.call_args.args[0]["CredentialBlob"], "sample-token")
        stored = {"CredentialBlob": "sample-token".encode("utf-16-le")}
        with patch.object(stable.win32cred, "CredRead", return_value=stored):
            self.assertEqual(stable.read_secret("test"), "sample-token")

    def test_key_survives_restarts(self):
        vault = {}
        with (patch.object(stable, "read_secret", vault.get),
              patch.object(stable, "save_secret", vault.__setitem__)):
            first = stable.board_key()
            self.assertTrue(first)
            self.assertEqual(first, stable.board_key())
            self.assertNotIn(stable.TOKEN, vault)

    def test_fixed_address_and_shutdown(self):
        sdk = Mock()
        sdk.forward.return_value.url.return_value = "https://test.invalid"
        stop = threading.Event()
        events = SimpleQueue()

        def verify(endpoint):
            self.assertEqual(endpoint, "https://test.invalid/mcp")
            stop.set()
            return 20

        with (patch.dict(sys.modules, ngrok=sdk), patch("pathlib.Path.write_text"),
              patch.object(sys, "path", sys.path.copy()),
              patch.object(stable, "read_secret", return_value="fake")):
            stable.run("http://127.0.0.1:1234", stop, events, verify, "fake")
        self.assertEqual(events.get_nowait(), "https://test.invalid/mcp")
        sdk.disconnect.assert_called_once_with("https://test.invalid")
