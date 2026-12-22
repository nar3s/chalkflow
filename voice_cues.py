"""Drive Proof Companion's existing MCP cues from a local playback recording."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent
TARGET = ROOT / "target"


class Board:
    """One MCP connection owns the turn until all reveals are submitted."""
    def __init__(self):
        self.process = subprocess.Popen(
            [ROOT / "board-link.exe"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            text=True, encoding="utf-8", creationflags=subprocess.CREATE_NO_WINDOW)
        self.request = 0

    def close(self):
        self.process.stdin.close()
        self.process.wait(timeout=5)

    def call(self, tool, **arguments):
        self.request += 1
        message = dict(jsonrpc="2.0", id=self.request, method="tools/call",
                       params=dict(name=tool, arguments=arguments))
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()
        reply = json.loads(self.process.stdout.readline())
        result = reply["result"]
        text = result["content"][0]["text"]
        if result.get("isError"):
            raise RuntimeError(text)
        return json.loads(text)


def stage(board, names):
    """Copy only selected visible pieces. Never change the source page."""
    info = board.call("list_pages")
    pages = {p["page"] for p in info["pieces"]
             if p["name"] in names and not p["hidden"]}
    if len(pages) != 1:
        raise ValueError("Select visible artwork on one page")
    selection = board.call("select_items", names=names, page=pages.pop())
    page = board.call("new_page")["page"]
    board.call("stage_selection", selection_id=selection["selection_id"], page=page)
    print("Staged page", page)


class Lesson:
    def __init__(self, board, page, steps):
        info = board.call("list_pages")
        if info["page"] != page:
            raise RuntimeError("Open the staged page first")
        self.targets = {p["name"]:p["version"] for p in info["pieces"]
                        if p["page"] == page and p["hidden"]}
        self.board = board
        self.page = page
        self.steps = []
        for step in steps:
            hidden = [s for s in step["pieces"] if f"live-{page}-{s}" in self.targets]
            if hidden:
                self.steps.append(dict(step, pieces=hidden))
        if not self.steps:
            raise RuntimeError("No staged artwork on this page")
        self.pending = set()
        self.index = 0
        self.turn = board.call("begin_turn")["turn"]

    def hear(self, words, seconds):
        if self.index >= len(self.steps):
            return
        step = self.steps[self.index]
        if not set(words).intersection(step["words"]):
            return
        for source in step["pieces"]:
            name = f"live-{self.page}-{source}"
            result = self.board.call("cue", turn=self.turn, cue_id=name, name=name,
                                     target_version=self.targets[name], effect="reveal",
                                     duration_ms=step.get("ms", 900), deadline_ms=5000)
            print(round(seconds, 2), name, result["state"], flush=True)
            if result["state"] not in ("first_frame_submitted", "complete", "pending"):
                raise RuntimeError(f"Board unavailable: {result['state']}")
            self.pending.add(name)
        self.index += 1

    def check_frames(self):
        for name in list(self.pending):
            report = self.board.call("cue_status", turn=self.turn, cue_id=name)
            state = report["state"]
            if state == "complete":
                self.pending.remove(name)
                print(name, "complete", flush=True)
            elif state not in ("pending", "first_frame_submitted"):
                raise RuntimeError(f"{name}: {state} {report.get('reason')}")


def playback(folder, continuation=None):
    """Follow a recording, optionally switching to an already running overlap."""
    pcm = folder / "sound.pcm"
    while not pcm.exists():
        if (folder / "stop").exists():
            return
        time.sleep(.05)
    with pcm.open("rb") as audio:
        while not (folder / "stop").exists():
            yield audio.read(19200), audio.tell() / 192000
        elapsed = audio.tell() / 192000
    if continuation is None or not (continuation / "sound.pcm").is_file():
        return
    # Skip the overlapping part already heard by the recognizer.
    with (continuation / "sound.pcm").open("rb") as audio:
        offset = audio.seek(0, os.SEEK_END)
        while not (continuation / "stop").exists():
            yield audio.read(19200), elapsed + (audio.tell() - offset) / 192000


def listen(folder, lesson, continuation=None):
    """Use partial hypotheses so a pause isn't required after each keyword."""
    sys.path.insert(0, str(TARGET / "speechlib"))
    from vosk import KaldiRecognizer, Model, SetLogLevel
    SetLogLevel(-1)
    model = TARGET / "words" / "vosk-model-small-en-us-0.15"
    recognizer = KaldiRecognizer(Model(str(model)), 48000)
    print("Listening for lesson cues", flush=True)
    check_at = time.monotonic()
    for data, seconds in playback(folder, continuation):
        if time.monotonic() >= check_at:
            lesson.check_frames()
            check_at = time.monotonic() + .4
        if lesson.index == len(lesson.steps) and not lesson.pending:
            break
        if not data:
            time.sleep(.03)
            continue
        # WASAPI loopback is stereo 48 kHz signed 16-bit. Take the left channel.
        mono = memoryview(data).cast("h")[::2].tobytes()
        if recognizer.AcceptWaveform(mono):
            words = json.loads(recognizer.Result())["text"]
        else:
            words = json.loads(recognizer.PartialResult())["partial"]
        lesson.hear(words.split()[-4:], seconds)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("plan", type=Path)
    parser.add_argument("--stage", action="store_true")
    parser.add_argument("--page", type=int)
    parser.add_argument("--recording", type=Path)
    parser.add_argument("--continuation", type=Path)
    args = parser.parse_args()
    steps = json.loads(args.plan.read_text(encoding="utf8"))
    board = Board()
    try:
        if args.stage:
            stage(board, [name for step in steps for name in step["pieces"]])
        elif args.page and args.recording:
            listen(args.recording, Lesson(board, args.page, steps), args.continuation)
        else:
            parser.error("Provide --stage or both --page and --recording")
    finally:
        board.close()


if __name__ == "__main__":
    main()
