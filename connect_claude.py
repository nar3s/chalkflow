import json, os
from pathlib import Path

local = Path(os.environ["LOCALAPPDATA"])
cfg = local / "Claude-Data/claude_pzs8sxrjxfjjc/claude_desktop_config.json"
old = local / "Packages/Claude_pzs8sxrjxfjjc/LocalCache/Roaming/Claude/claude_desktop_config.json"
exe = Path(__file__).resolve().with_name("board-link.exe")
assert exe.is_file()
before = cfg.read_bytes()
settings = json.loads(before)
entry = {"command":str(exe),"args":[]}
servers = settings.setdefault("mcpServers", {})
if "proof-board" not in servers:
    servers["proof-board"] = entry
    with cfg.with_suffix(".before-proof-board.bak").open("xb") as backup:
        backup.write(before)
    tmp = cfg.with_suffix(".proof-board.tmp")
    with tmp.open("x",encoding="utf8") as file:
        json.dump(settings,file,indent=2,ensure_ascii=False)
    if cfg.read_bytes()!=before:
        raise RuntimeError("Claude settings changed during setup")
    tmp.replace(cfg)
assert json.loads(cfg.read_bytes())["mcpServers"]["proof-board"]==entry
if old.exists() and json.loads(old.read_bytes())=={"mcpServers":{"proof-board":entry}}:
    old.unlink()
print("Board entry verified in active settings")
