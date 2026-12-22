# ChalkFlow

ChalkFlow is a Windows whiteboard for working through mathematics on your own or with an AI tutor. Write a proof by hand, keep a typed draft beside it, and save attempts for review. A connected tutor can read the shared board, draw a diagram, and point to a step while you discuss it.

The desktop window is called **Proof Companion**. The optional **Proof Board** connector uses the Model Context Protocol (MCP). You can use the whiteboard offline without an AI account.

## Start the whiteboard

Use PowerShell in the project root on Windows. Install Rust through rustup and the Windows C++ build tools with the Windows SDK. The project pins Rust 1.91.1 in [rust-toolchain.toml](rust-toolchain.toml).

For the desktop app alone, run:

```powershell
cargo run --locked
```

1. Enter a problem and write on the board with a pen or mouse.
2. Press **F11** for full screen. Use **Next page** or enter a page number and choose **Go**.
3. Use **Save** to keep the session locally. **Save attempt & copy review request** preserves a typed attempt and copies a prompt you can send to a tutor.

Leave **Share board with local tutor tools** off for private practice.

## Add equations and PDF export

These features use separate local helpers. Install only the ones you need.

| Feature | Requirement | Setup from the project root |
| --- | --- | --- |
| Typeset TeX equations and matrices | Node.js and npm | `npm ci` |
| PDF and session export | Python with ReportLab | `python -m pip install reportlab` |

The equation renderer uses [src/math.cjs](src/math.cjs) and MathJax from the build checkout. Keep that directory and its installed dependencies available after compiling.

The exporter first looks for Python at `%LOCALAPPDATA%\Programs\Python\Python313\python.exe`, then falls back to `python` on PATH. Install ReportLab in the interpreter the app uses. To check it, run `python -I -c "import reportlab"` with that interpreter.

**Export PDF** creates a new folder under `Progress` beside the running executable. Each export includes `proof.pdf`, `session.json`, and separate SVG files for supported diagrams. The app adds an entry to `Progress/Progress.md`. **Archive & new** exports the current session before starting a fresh one.

## Connect a tutor

Build both release binaries. The desktop app and connector must run under the same Windows account so they can access the same board.

```powershell
cargo build --release --locked --bins
.\target\release\proof-companion.exe
```

Choose one connection method below. In Proof Companion, turn on **Share board with local tutor tools** when you are ready to share.

### Local MCP over standard input and output

In a client that supports local MCP servers, add a server named `proof-board`. Use the absolute path to `target\release\board-link.exe` as its command, with no arguments. Get the path with:

```powershell
(Resolve-Path .\target\release\board-link.exe).Path
```

Let the client launch the executable. Restart or refresh the client after adding the server. This connection does not require a public tunnel.

### Remote MCP over HTTPS

Use this option if your client requires a remote MCP URL. The Python launcher runs the local connector and exposes it through an authenticated ngrok tunnel. Board requests and responses pass through the tunnel provider and your chosen client.

Install Python 3.11 or later with Tkinter. The launcher expects `board-link.exe` beside [remote_board.py](remote_board.py). After building, run:

```powershell
Copy-Item .\target\release\board-link.exe .\board-link.exe
python -m pip install httpx starlette uvicorn pywin32 ngrok
python .\remote_board.py
```

1. Complete the first-run ngrok setup in **Proof Board Remote**. Wait for **Remote board ready**.
2. Choose **Copy MCP URL** and paste it into your client's remote connector settings.
3. For a client using bearer authentication, use **Copy API key** in the launcher and paste it into the client's private authentication field. For the Gemini OAuth flow, use **Copy Gemini code** on the Proof Board sign-in page within three minutes.
4. Keep the launcher open or minimized. **Stop tunnel** ends remote access. Turn off sharing in Proof Companion to stop board access for local and remote tutors.

For later sessions, run `python .\remote_board.py` again. The launcher stores the ngrok token and board key in Windows Credential Manager. Use `python .\remote_board.py --setup` to repeat ngrok setup. Keep credentials, pairing codes, and private connector settings out of source files and issue reports.

### Try a short lesson

Start in a text chat and ask:

> Use Proof Board to list the pages and tell me which page is open. Find empty space on that page, draw a blue triangle named ABC, and point to vertex A for four seconds. Leave my handwriting unchanged.

Check the reported page and confirm the triangle appears. Ask the tutor to zoom in on ABC, then use **Fit page** to restore the full view.

Voice runs in the external tutor app. A client may offer MCP tools in text chat but omit them in a voice call. Test the same request in voice separately. Live cues can coordinate reveals and highlights with a supporting client. They do not guarantee word-by-word synchronization with arbitrary speech.

## Board tools

| Goal | Example MCP tools |
| --- | --- |
| Inspect handwriting, drawings, and available space | `read_board`, `list_pages`, `find_space` |
| Draw and explain | `draw_svg`, `draw_diagram`, `write_math`, `put_image` |
| Guide attention | `point_at`, `zoom_to`, `reveal_piece`, `highlight_piece` |
| Move, resize, or duplicate a selection | `select_items`, `transform_selection`, `copy_selection`, `paste_selection` |
| Correct an edit or save the lesson | `undo_tutor`, `redo_tutor`, `save_session` |

Pages are numbered from 1. Tutor drawings use a 1000 × 700 coordinate system with the origin at the upper left. Name a drawing when creating it so the tutor can refer to it later. `find_space` estimates a free rectangle without reserving it. Pointer and zoom effects do not change the saved proof.

## Data and privacy

- The app stores the workspace in `%LOCALAPPDATA%\ProofCompanion\sessions.sqlite3` and live coordination state in `control.sqlite3` in the same directory.
- Sharing allows connected tools to request board content, including the problem, draft, handwriting, and tutor work across pages. It also allows edits. Share only with clients you trust.
- Exported files can contain personal work and feedback. Review them before sharing. When using `cargo run`, exports are under `target\debug\Progress`. Move any exports you want to keep outside `target` before running `cargo clean`.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| The tutor cannot read the board | Check the sharing switch and ask the client to call `list_pages` in text chat. For remote access, verify that the launcher shows **Remote board ready**. |
| New tools are missing after a rebuild | Stop the connector, replace the executable used by your client, then restart the connector and refresh the client's tool list. The remote launcher uses the copy in the project root. |
| Equations fail to render | Run `npm ci` in the original build checkout and check that `node` is on PATH. |
| PDF export fails | Check the Python interpreter and ReportLab installation described above. |

## Development

Install the equation, export, and remote dependencies above for the full test suite. Run from the project root:

```powershell
rustup component add rustfmt clippy
cargo fmt --check
cargo test --release --locked
cargo clippy --release --locked --all-targets -- -D warnings
python -m unittest discover -s tests -p "test_*.py"
```

The desktop UI lives in [src/main.rs](src/main.rs). The [MCP adapter](src/bin/board-link.rs) and desktop UI share [BoardService](src/board_service.rs). The [repository](src/repository.rs) handles common SQLite operations.


