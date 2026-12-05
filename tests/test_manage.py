import io
import os
import socket
from pathlib import Path
from contextlib import redirect_stdout, redirect_stderr
from types import SimpleNamespace
import tempfile
import unittest
from unittest import mock

import solvera
from solvera_server.config import DataLock, Settings
from solvera_server.storage import Store


ROOT = Path(__file__).resolve().parents[1]
(ROOT / ".tmp").mkdir(exist_ok=True)


class FakeTerminal:
    def __init__(self, keys=()):
        self.keys = iter(keys)
        self.output = []

    def clear(self):
        self.output.append("<clear>")

    def write(self, text):
        self.output.append(text)

    def show_cursor(self):
        pass

    def hide_cursor(self):
        pass

    def read_key(self):
        return next(self.keys)


class ManageCliTests(unittest.TestCase):
    def test_update_env_file_preserves_comments_and_other_keys(self):
        with tempfile.TemporaryDirectory(prefix="manage-test-", dir=ROOT / ".tmp") as tmp:
            path = Path(tmp) / ".env"
            path.write_text("# keep this\nIMAGE_PROVIDER=disabled\nOTHER=value\n", encoding="utf-8")
            solvera.update_env_file({"IMAGE_PROVIDER": "flux", "VOICE_PROVIDER": "local"}, path)
            text = path.read_text(encoding="utf-8")
            self.assertIn("# keep this\nIMAGE_PROVIDER=flux\nOTHER=value\n", text)
            self.assertTrue(text.endswith("VOICE_PROVIDER=local\n"))

    def test_create_user_and_persona(self):
        with tempfile.TemporaryDirectory(prefix="manage-test-", dir=ROOT / ".tmp") as tmp:
            with mock.patch.dict(os.environ, {"AGENT_DATA_DIR": tmp}):
                with redirect_stdout(io.StringIO()):
                    solvera.main(["create-user", "alice"])
                    solvera.main(["create-persona", "alice", "小满", "--core", "你是小满。"])
                store = Store(Path(tmp) / "agent.sqlite3")
                user = store.rows("SELECT id,name FROM users WHERE name='alice'")[0]
                rows = store.rows("SELECT name,core,revision FROM personas WHERE user_id=? ORDER BY rowid", (user["id"],))
                self.assertEqual([row["name"] for row in rows], ["温和", "直接", "小满"])
                self.assertEqual(rows[-1]["core"], "你是小满。")
                self.assertEqual(rows[-1]["revision"], 0)

    def test_image_and_voice_switches_write_env_file(self):
        with tempfile.TemporaryDirectory(prefix="manage-test-", dir=ROOT / ".tmp") as tmp:
            path = Path(tmp) / ".env"
            path.write_text("IMAGE_PROVIDER=disabled\nVOICE_PROVIDER=disabled\n", encoding="utf-8")
            with mock.patch.dict(os.environ, {}, clear=False), \
                    mock.patch.object(solvera, "ENV_PATH", path), \
                    mock.patch.object(solvera, "_INITIAL_ENV_KEYS", frozenset()), \
                    redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                solvera.main(["image", "on", "--provider", "flux", "--device", "cpu", "--dtype", "bf16"])
                solvera.main(["voice", "on", "--provider", "mock", "--tts-device", "cpu", "--reference"])
                self.assertEqual(os.environ.get("IMAGE_PROVIDER"), "flux")
                self.assertEqual(os.environ.get("VOICE_PROVIDER"), "mock")
            values = solvera._env_file_values(path)
            self.assertEqual(values["IMAGE_PROVIDER"], "flux")
            self.assertEqual(values["IMAGE_DEVICE"], "cpu")
            self.assertEqual(values["IMAGE_DTYPE"], "bf16")
            self.assertEqual(values["VOICE_PROVIDER"], "mock")
            self.assertEqual(values["VOICE_TTS_DEVICE"], "cpu")
            self.assertEqual(values["VOICE_REFERENCE_ENABLED"], "1")
            with mock.patch.dict(os.environ, {}, clear=False), \
                    mock.patch.object(solvera, "ENV_PATH", path), \
                    mock.patch.object(solvera, "_INITIAL_ENV_KEYS", frozenset()), \
                    redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                solvera.main(["image", "off"])
                solvera.main(["voice", "off"])
            values = solvera._env_file_values(path)
            self.assertEqual(values["IMAGE_PROVIDER"], "disabled")
            self.assertEqual(values["VOICE_PROVIDER"], "disabled")

    def test_cpu_flux_rejects_fp16(self):
        with tempfile.TemporaryDirectory(prefix="manage-test-", dir=ROOT / ".tmp") as tmp:
            path = Path(tmp) / ".env"
            path.write_text("IMAGE_PROVIDER=disabled\n", encoding="utf-8")
            with mock.patch.object(solvera, "ENV_PATH", path), redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit):
                    solvera.main(["image", "on", "--provider", "flux", "--device", "cpu", "--dtype", "fp16"])


    def test_voice_reference_switch_writes_env_file(self):
        with tempfile.TemporaryDirectory(prefix="manage-test-", dir=ROOT / ".tmp") as tmp:
            path = Path(tmp) / ".env"
            path.write_text("VOICE_REFERENCE_ENABLED=0\n", encoding="utf-8")
            with mock.patch.dict(os.environ, {}, clear=False), \
                    mock.patch.object(solvera, "ENV_PATH", path), \
                    mock.patch.object(solvera, "_INITIAL_ENV_KEYS", frozenset()), \
                    redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                solvera.main(["voice", "reference", "on"])
                self.assertEqual(solvera._env_file_values(path)["VOICE_REFERENCE_ENABLED"], "1")
                self.assertEqual(os.environ.get("VOICE_REFERENCE_ENABLED"), "1")
                solvera.main(["voice", "reference", "off"])
                self.assertEqual(solvera._env_file_values(path)["VOICE_REFERENCE_ENABLED"], "0")
                self.assertEqual(os.environ.get("VOICE_REFERENCE_ENABLED"), "0")

    def test_model_warm_commands_are_registered(self):
        parser = solvera.build_parser()
        for argv in (["warm-memory-gate"], ["download-image-model"],
                     ["download-voice-models", "--model", "asr"],
                     ["warm-image-model", "--download"],
                     ["warm-voice-models", "--model", "asr", "--download"]):
            args = parser.parse_args(argv)
            self.assertIsNotNone(args.handler)

    def test_model_downloads_go_to_expected_directories(self):
        with tempfile.TemporaryDirectory(prefix="manage-test-", dir=ROOT / ".tmp") as tmp:
            settings = Settings(data_dir=Path(tmp))
            calls = []

            def fake_download(**kwargs):
                calls.append(kwargs)
                return "/fake/snapshot"

            with mock.patch.object(solvera, "_hf_snapshot_download", side_effect=fake_download):
                image = solvera.download_image_model(settings)
                voice = solvera.download_voice_models(settings, "both")
            cache = Path(tmp) / ".cache"
            self.assertEqual(image["repo"], "black-forest-labs/FLUX.2-klein-4B")
            self.assertEqual(calls[0]["cache_dir"], str(cache / "flux"))
            self.assertEqual(calls[1]["repo_id"], "deepdml/faster-whisper-large-v3-turbo-ct2")
            self.assertEqual(calls[1]["local_dir"], str(cache / "voice-models" / "faster-whisper-large-v3-turbo-ct2"))
            self.assertEqual(calls[2]["repo_id"], "k2-fsa/OmniVoice")
            self.assertEqual(calls[2]["local_dir"], str(cache / "voice-models" / "OmniVoice"))
            self.assertEqual([item["model"] for item in voice["models"]], ["asr", "tts"])

    def test_serve_reports_port_in_use(self):
        with tempfile.TemporaryDirectory(prefix="manage-test-", dir=ROOT / ".tmp") as tmp:
            blocker = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            blocker.bind(("127.0.0.1", 0))
            blocker.listen(1)
            try:
                with mock.patch.dict(os.environ, {"AGENT_DATA_DIR": tmp}):
                    with self.assertRaises(SystemExit) as raised:
                        solvera.command_serve(SimpleNamespace(host="127.0.0.1", port=blocker.getsockname()[1],
                                                              create_user=None))
                self.assertIn("端口已被占用", str(raised.exception))
            finally:
                blocker.close()

    def test_serve_reports_data_directory_lock(self):
        with tempfile.TemporaryDirectory(prefix="manage-test-", dir=ROOT / ".tmp") as tmp:
            probe = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
            probe.close()
            lock = DataLock(Path(tmp))
            lock.acquire()
            try:
                with mock.patch.dict(os.environ, {"AGENT_DATA_DIR": tmp}):
                    with self.assertRaises(SystemExit) as raised:
                        solvera.command_serve(SimpleNamespace(host="127.0.0.1", port=port, create_user=None))
                self.assertIn("数据目录已被另一个服务器进程占用", str(raised.exception))
            finally:
                lock.close()

    def test_no_command_prints_help_outside_tty(self):
        output = io.StringIO()
        with mock.patch.object(solvera.sys.stdin, "isatty", return_value=False), redirect_stdout(output):
            solvera.main([])
        self.assertIn("usage:", output.getvalue())


class TuiTests(unittest.TestCase):
    def app(self, keys):
        import solvera_tui
        app = solvera_tui.SolveraTUI()
        app.term = FakeTerminal(keys)
        app.status_summary = lambda: "status"
        return app

    def test_select_supports_arrows_digits_and_escape(self):
        self.assertEqual(self.app(["down", "down", "up", "enter"]).select("测试", ["a", "b", "c"]), 1)
        self.assertEqual(self.app(["3"]).select("测试", ["a", "b", "c"]), 2)
        self.assertIsNone(self.app(["q"]).select("测试", ["a", "b"]))

    def test_tui_requires_interactive_terminal(self):
        import solvera_tui
        with mock.patch.object(solvera_tui.sys.stdin, "isatty", return_value=False):
            with self.assertRaises(SystemExit):
                solvera_tui.run()


if __name__ == "__main__":
    unittest.main()
