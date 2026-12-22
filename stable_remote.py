"""One-time ngrok setup and per-user Windows credential storage."""
import os
from pathlib import Path
import secrets
import sys
import tkinter as tk
from tkinter import ttk
import webbrowser

import pywintypes
import win32cred


TOKEN = "ProofCompanion/ngrok"
BOARD_KEY = "ProofCompanion/remote-mcp"
SDK = Path(os.environ["LOCALAPPDATA"]) / "ProofCompanion/Remote/sdk"
DASHBOARD = "https://dashboard.ngrok.com/get-started/your-authtoken"


def read_secret(name):
    try:
        entry = win32cred.CredRead(name, win32cred.CRED_TYPE_GENERIC)
    except pywintypes.error as exc:
        if exc.winerror == 1168:  # ERROR_NOT_FOUND
            return None
        raise
    blob = entry["CredentialBlob"]
    return blob.decode("utf-16-le") if isinstance(blob, bytes) else blob


def save_secret(name, value):
    win32cred.CredWrite({
        "Type": win32cred.CRED_TYPE_GENERIC,
        "TargetName": name,
        "UserName": "Proof Companion",
        "CredentialBlob": value,
        "Persist": win32cred.CRED_PERSIST_LOCAL_MACHINE,
    }, 0)


def board_key():
    key = read_secret(BOARD_KEY)
    if key is None:
        key = secrets.token_urlsafe(32)
        save_secret(BOARD_KEY, key)
    return key


def prompt_token(parent):
    dialog = tk.Toplevel(parent)
    dialog.title("Proof Board • One-time setup")
    dialog.resizable(False, False)
    frame = ttk.Frame(dialog, padding=20)
    frame.pack()
    ttk.Label(frame, text="Connect your free ngrok domain", font=("Segoe UI", 14, "bold")).pack(anchor="w")
    ttk.Label(frame, text="Sign in to ngrok, copy Your Authtoken and paste it below.").pack(anchor="w", pady=8)
    ttk.Button(frame, text="Open ngrok dashboard", command=lambda: webbrowser.open(DASHBOARD)).pack(anchor="w")
    field = ttk.Entry(frame, width=56, show="•")
    field.pack(pady=12)
    ttk.Label(frame, text="Saved in Windows Credential Manager. Claude uses a separate key.").pack(anchor="w")
    feedback = tk.StringVar()
    ttk.Label(frame, textvariable=feedback).pack(anchor="w")
    result = None

    def submit(*_):
        nonlocal result
        token = field.get().strip()
        if not token or len(token) > 512 or any(c.isspace() for c in token):
            feedback.set("Paste just the token, without a command or spaces.")
            return
        result = token
        dialog.destroy()

    ttk.Button(frame, text="Connect", command=submit).pack(anchor="e")
    dialog.bind("<Return>", submit)
    dialog.after(150, field.focus_force)
    parent.wait_window(dialog)
    return result


def run(local_url, stop, events, verify, token):
    # Keep the account token out of process command lines, child environments and logs.
    sys.path.insert(0, str(SDK))
    import ngrok

    def report(message):
        # Only public endpoint status goes to disk. Never store provider exceptions or keys.
        try:
            (SDK.parent / "connection.log").write_text(message, encoding="utf-8")
        except OSError:
            pass
        print(message, flush=True)

    report("Connecting")
    try:
        listener = ngrok.forward(local_url, authtoken=token)
    except Exception as exc:
        import re
        code = re.search(r"ERR_NGROK_\d+", str(exc))
        reason = code.group() if code else type(exc).__name__
        events.put(f"ngrok connection failed ({reason}). Check token and connection.")
        report(f"ngrok connection failed {reason}")
        return

    url = listener.url()
    try:
        if not url.startswith("https://"):
            events.put("ngrok did not supply an HTTPS address.")
            return
        if token != read_secret(TOKEN):
            save_secret(TOKEN, token)
        endpoint = url.rstrip("/") + "/mcp"
        for delay in (1, 3, 6, 12, 25):
            if stop.wait(delay):
                return
            try:
                count = verify(endpoint)
            except Exception as exc:
                report(f"Verification failed {type(exc).__name__}")
                continue
            report(f"Verified {endpoint} {count} tools")
            events.put(endpoint)
            stop.wait()
            return
        events.put("Could not verify the ngrok address. Close and reopen to retry.")
    finally:
        ngrok.disconnect(url)
