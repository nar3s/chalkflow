"""Single-user Streamable HTTP transport for the Rust board-link."""
import asyncio
import json
import os
from pathlib import Path
import queue
import re
import secrets
import socket
import subprocess
import sys
import threading
import time
import tkinter as tk
from tkinter import messagebox, ttk

import httpx
from starlette.applications import Starlette
from starlette.responses import JSONResponse, Response
from starlette.routing import Route
import uvicorn
from gemini_oauth import GeminiAuth


ROOT = Path(__file__).resolve().parent
TUNNEL = Path(os.environ["LOCALAPPDATA"]) / "ProofCompanion/Remote/cloudflared.exe"
LIMIT = 18 * 1024 * 1024
KEY = secrets.token_urlsafe(32)
INSTANCE = secrets.token_urlsafe(24)
EVENTS = queue.SimpleQueue()


class Board:
    """Keep the same Rust process across calls so cue tokens remain valid."""

    def __init__(self):
        self.pending = {}
        self.lock = asyncio.Lock()
        self.child = None
        self.tools = set()

    async def start(self):
        self.child = await asyncio.create_subprocess_exec(
            str(ROOT / "board-link.exe"), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            limit=32 * 1024 * 1024, creationflags=subprocess.CREATE_NO_WINDOW,
        )
        self.reader = asyncio.create_task(self.read_replies())

    async def read_replies(self):
        try:
            while line := await self.child.stdout.readline():
                message = json.loads(line)
                future = self.pending.get(message.get("id"))
                if future is not None and not future.done():
                    future.set_result(message)
        finally:
            for future in self.pending.values():
                if not future.done():
                    future.set_exception(ConnectionError("Board connector closed"))

    async def send(self, message):
        async with self.lock:
            self.child.stdin.write(json.dumps(message, ensure_ascii=False).encode() + b"\n")
            await self.child.stdin.drain()

    async def call(self, message):
        request_id = message["id"]
        if request_id in self.pending or len(self.pending) >= 16:
            return Response(status_code=429)
        future = asyncio.get_running_loop().create_future()
        self.pending[request_id] = future
        # Log only known tool names and timings, never proof data, credentials or IDs.
        params = message.get("params")
        tool = params.get("name") if isinstance(params, dict) else None
        label = tool if isinstance(tool, str) and tool in self.tools else "unknown"
        started = time.monotonic()
        outcome = "interrupted"
        if message["method"] == "tools/call":
            print(time.strftime("%Y-%m-%d %H:%M:%S"), label, "received", flush=True)
        try:
            async with asyncio.timeout(60):
                await self.send(message)
                result = await future
            payload = result.get("result", {})
            if message["method"] == "tools/list":
                self.tools = {entry["name"] for entry in payload.get("tools", [])}
            outcome = "error" if "error" in result or payload.get("isError") else "OK"
            return JSONResponse(result, headers={"Cache-Control": "no-store"})
        except asyncio.TimeoutError:
            outcome = "timeout"
            await self.send({"jsonrpc":"2.0", "method":"notifications/cancelled",
                             "params":{"requestId":request_id}})
            return Response(status_code=504)
        finally:
            self.pending.pop(request_id, None)
            if message["method"] == "tools/call":
                elapsed = round((time.monotonic() - started) * 1000)
                print(time.strftime("%Y-%m-%d %H:%M:%S"), label, outcome, elapsed, "ms", flush=True)


board = Board()
# Each client needs a distinct Rust session for clipboard IDs, undo and live turns.
gemini_board = Board()
gemini = GeminiAuth()


async def mcp(request):
    if request.headers.get("origin") not in (None, "https://claude.ai", "https://gemini.google.com"):
        return Response(status_code=403)
    auth = request.headers.get("authorization", "")
    if secrets.compare_digest(auth.encode(), f"Bearer {KEY}".encode()):
        connector = board
    elif gemini.valid(auth):
        connector = gemini_board
    else:
        return Response(status_code=401, headers={"WWW-Authenticate": gemini.challenge(),
                                                 "X-Proof-Instance": INSTANCE})
    if request.headers.get("content-type", "").split(";")[0].strip() != "application/json":
        return Response(status_code=415)
    body = bytearray()
    async for chunk in request.stream():
        if len(body) + len(chunk) > LIMIT:
            return Response(status_code=413)
        body.extend(chunk)
    try:
        message = json.loads(body)
    except (ValueError, RecursionError):
        return Response(status_code=400)
    if not isinstance(message, dict) or message.get("jsonrpc") != "2.0":
        return Response(status_code=400)
    if "id" not in message:
        if message.get("method") == "notifications/cancelled":
            await connector.send(message)
        return Response(status_code=202)
    if type(message["id"]) not in (int, str) or not isinstance(message.get("method"), str):
        return Response(status_code=400)
    if connector.reader.done():
        return Response(status_code=503)
    return await connector.call(message)


app = Starlette(routes=[Route("/mcp", mcp, methods=["POST"]), *gemini.routes()])


def verify(url):
    # Send only protocol metadata through the public endpoint during setup.
    with httpx.Client(timeout=12, follow_redirects=False) as client:
        headers = {"Accept": "application/json, text/event-stream"}
        request = {"jsonrpc": "2.0", "id": 1, "method": "initialize",
                   "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                              "clientInfo": {"name": "board-check", "version": "1"}}}
        response = client.post(url, json=request, headers=headers)
        if response.status_code != 401 or response.headers.get("X-Proof-Instance") != INSTANCE:
            raise RuntimeError(f"Expected authentication challenge, received {response.status_code}")
        headers["Authorization"] = f"Bearer {KEY}"
        result = client.post(url, json=request, headers=headers).raise_for_status().json()
        if result["result"]["serverInfo"]["name"] != "proof-board":
            raise RuntimeError("Unexpected server")
        response = client.post(url, headers=headers, json={
            "jsonrpc": "2.0", "method": "notifications/initialized"})
        response.raise_for_status()
        result = client.post(url, headers=headers, json={
            "jsonrpc":"2.0", "method":"tools/list", "id":2}).raise_for_status().json()
        tools = {tool["name"] for tool in result["result"]["tools"]}
        if not {"read_board", "draw_svg", "cue", "list_pages", "move_items"} <= tools:
            raise RuntimeError("Incomplete tool registry")
        return len(tools)


def run_tunnel(local_url, stop):
    process = subprocess.Popen(
        [str(TUNNEL), "tunnel", "--no-autoupdate", "--protocol", "http2", "--url", local_url],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace",
        creationflags=subprocess.CREATE_NO_WINDOW,
    )
    def watch():
        stop.wait()
        if process.poll() is None:
            process.terminate()

    threading.Thread(target=watch, daemon=True).start()
    for line in process.stdout:
        print(line.rstrip(), flush=True)
        if "Unauthorized: Tunnel not found" in line:
            EVENTS.put("Cloudflare expired this URL. Restart Proof Board Remote.")
            process.terminate()
            return
        match = re.search(r"https://[a-z0-9-]+\.trycloudflare\.com\b", line)
        if match:
            url = match.group() + "/mcp"
            # Avoid caching a negative DNS answer while the new name propagates.
            for delay in (12, 5, 10, 15, 30, 60):
                if stop.wait(delay):
                    return
                try:
                    count = verify(url)
                except Exception as error:
                    print("Verification:", type(error).__name__, str(error)[:200], flush=True)
                    continue
                print("Verified", url, count, "tools", flush=True)
                EVENTS.put(url)
                break
            else:
                EVENTS.put("Could not verify the public connection.")
                process.terminate()
                return
    if not stop.is_set():
        EVENTS.put("Tunnel closed. Restart the remote board.")


def server_config():
    # pythonw.exe has no console. Uvicorn's default formatter probes stdout.
    return uvicorn.Config(app, access_log=False, proxy_headers=False, ws="none",
                          use_colors=False, log_level="warning", timeout_graceful_shutdown=2)


async def serve(sock, stop):
    server = uvicorn.Server(server_config())
    await board.start()
    try:
        await gemini_board.start()
        task = asyncio.create_task(server.serve(sockets=[sock]))
        try:
            while not stop.is_set() and not task.done() and not board.reader.done():
                await asyncio.sleep(0.2)
        finally:
            server.should_exit = True
            await task
    finally:
        stop.set()
        for connector in (board, gemini_board):
            if connector.child is not None:
                connector.child.stdin.close()
                await connector.child.wait()


def main():
    global KEY
    root = tk.Tk()
    quick = "--quick" in sys.argv
    if not quick:
        import stable_remote
        root.withdraw()
        try:
            token = None if "--setup" in sys.argv else stable_remote.read_secret(stable_remote.TOKEN)
            if not token:
                token = stable_remote.prompt_token(root)
            if not token:
                root.destroy()
                return
            KEY = stable_remote.board_key()
        except Exception:
            messagebox.showerror("Proof Board Remote", "Cannot access Windows Credential Manager.", parent=root)
            root.destroy()
            return
        root.deiconify()
    root.title("Proof Board Remote" if quick else "Proof Board Remote • Fixed address")
    root.resizable(False, False)
    panel = ttk.Frame(root, padding=18)
    panel.pack()
    status = tk.StringVar(value="Connecting to Cloudflare…" if quick else "Connecting to ngrok…")
    ttk.Label(panel, textvariable=status).pack(anchor="w", pady=6)
    address = tk.StringVar()
    ttk.Entry(panel, width=64, textvariable=address, state="readonly").pack()
    ttk.Label(panel, text="Claude authentication: API key  •  Authorization: Bearer").pack(anchor="w", pady=8)
    buttons = ttk.Frame(panel)
    buttons.pack(fill="x")

    def copy(value):
        root.clipboard_clear()
        root.clipboard_append(value)

    def copy_key():
        copy(KEY)
        status.set("Key copied. Paste it into Claude’s API key field.")

    def copy_gemini():
        if address.get():
            copy(gemini.pairing_code())
            status.set("Paste into the Proof Board sign-in page within three minutes.")

    if not quick:
        ttk.Button(buttons, text="Copy Gemini code", command=copy_gemini).pack(side="left")

    url_button = ttk.Button(buttons, text="Copy MCP URL", command=lambda: copy(address.get()), state="disabled")
    url_button.pack(side="left")
    key_button = ttk.Button(buttons, text="Copy API key", command=copy_key, state="disabled")
    key_button.pack(side="left", padx=8)
    ttk.Button(buttons, text="Stop tunnel", command=root.destroy).pack(side="right")
    ttk.Label(panel, text="Minimize to stay connected. Stop tunnel ends remote access.").pack(anchor="w", pady=8)
    def on_close():
        notice = ("Stopping disconnects Claude and expires this URL." if quick else
                  "Stopping disconnects Claude. Your address and key stay saved.")
        if messagebox.askyesno("Stop remote access?",
                              notice + "\nChoose No to minimize and keep the tunnel running.",
                              parent=root):
            root.destroy()
        else:
            root.iconify()

    root.protocol("WM_DELETE_WINDOW", on_close)
    stop = threading.Event()
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    sock.listen()
    local = f"http://127.0.0.1:{sock.getsockname()[1]}"
    worker = threading.Thread(target=asyncio.run, args=(serve(sock, stop),))
    worker.start()
    if quick:
        tunnel = threading.Thread(target=run_tunnel, args=(local, stop), daemon=True)
    else:
        tunnel = threading.Thread(target=stable_remote.run,
                                  args=(local, stop, EVENTS, verify, token), daemon=True)
    tunnel.start()

    def poll():
        if not EVENTS.empty():
            event = EVENTS.get()
            if event.startswith("https://"):
                if not quick:
                    gemini.issuer = event.removesuffix("/mcp")
                status.set("Remote board ready. Use the sharing switch on the board to control access.")
                address.set(event)
                url_button.configure(state="normal")
                key_button.configure(state="normal")
            else:
                status.set(event)
                address.set("")
                url_button.configure(state="disabled")
                key_button.configure(state="disabled")
        if not worker.is_alive():
            stop.set()
            address.set("")
            url_button.configure(state="disabled")
            key_button.configure(state="disabled")
            status.set("Server stopped. Close this window.")
        root.after(300, poll)

    poll()
    try:
        root.mainloop()
    finally:
        stop.set()
        worker.join()
        tunnel.join(timeout=3)


if __name__ == "__main__":
    main()
