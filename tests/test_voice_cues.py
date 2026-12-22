import unittest
import tempfile
from pathlib import Path
from unittest.mock import Mock

from voice_cues import Lesson, playback


class VoiceCuesTest(unittest.TestCase):
    def test_overlapping_recordings_do_not_repeat_audio(self):
        with tempfile.TemporaryDirectory() as root:
            first = Path(root)
            second = first / "next"
            second.mkdir()
            for folder in [first, second]:
                (folder / "sound.pcm").write_bytes(b"same")
            stream = playback(first, second)
            self.assertEqual(next(stream)[0], b"same")
            (first / "stop").touch()
            self.assertEqual(next(stream)[0], b"")
            with (second / "sound.pcm").open("ab") as audio:
                audio.write(b"more")
            self.assertEqual(next(stream)[0], b"more")
            (second / "stop").touch()
            self.assertEqual(list(stream), [])

    def setUp(self):
        self.board = Mock()
        self.board.call.side_effect = [
            {"page": 4, "pieces": [
                {"page": 4, "name": "live-4-grid", "version": "1", "hidden": False},
                {"page": 4, "name": "live-4-u", "version": "2", "hidden": True},
                {"page": 4, "name": "live-4-v", "version": "3", "hidden": True},
            ]},
            {"turn": "current"},
            {"state": "first_frame_submitted"},
            {"state": "complete"},
        ]
        self.lesson = Lesson(self.board, 4, [
            {"words": ["blue"], "pieces": ["grid", "u"]},
            {"words": ["red"], "pieces": ["v"]},
        ])

    def test_order_repeated_partial_and_existing_grid(self):
        for word in ["red", "blue", "blue"]:
            self.lesson.hear([word], 1)
        self.board.call.assert_called_with(
            "cue", turn="current", cue_id="live-4-u", name="live-4-u",
            target_version="2", effect="reveal", duration_ms=900, deadline_ms=5000)
        self.assertEqual(self.board.call.call_count, 3)
        self.lesson.check_frames()
        self.assertFalse(self.lesson.pending)

    def test_expired_reveal_stops_lesson(self):
        self.board.call.side_effect = [{"state":"pending"}, {"state":"expired"}]
        self.lesson.hear(["blue"], 1)
        with self.assertRaisesRegex(RuntimeError, "expired"):
            self.lesson.check_frames()
