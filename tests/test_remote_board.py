"""In-process HTTP checks against an isolated board. No tunnel or live data."""
import os
import tempfile
import unittest
from unittest.mock import AsyncMock, Mock, patch

import httpx

import remote_board as remote


class RemoteBoardTest(unittest.IsolatedAsyncioTestCase):
    async def test_remote_clients_have_separate_edit_sessions(self):
        def connector():
            result = Mock()
            result.reader.done.return_value = False
            result.call = AsyncMock(return_value=remote.JSONResponse({"ok": True}))
            return result

        claude, gemini = connector(), connector()
        transport = httpx.ASGITransport(app=remote.app)
        with patch.object(remote, "board", claude), patch.object(remote, "gemini_board", gemini), \
                patch.object(remote.gemini, "valid", side_effect=lambda auth: auth == "Bearer test-oauth"):
            async with httpx.AsyncClient(transport=transport, base_url="http://localhost") as client:
                for credential in [remote.KEY, "test-oauth"]:
                    reply = await client.post("/mcp", headers={"Authorization": "Bearer "+credential},
                                              json={"jsonrpc":"2.0", "id":1, "method":"tools/list"})
                    self.assertEqual(reply.status_code, 200)
        claude.call.assert_awaited_once()
        gemini.call.assert_awaited_once()

    def test_windows_shortcut_without_console(self):
        with patch("sys.stdout", None), patch("sys.stderr", None):
            remote.server_config()

    async def test_access_and_discovery(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, LOCALAPPDATA=tmp):
            with patch.object(remote, "board", remote.Board()):
                await remote.board.start()
                try:
                    transport = httpx.ASGITransport(app=remote.app)
                    async with httpx.AsyncClient(transport=transport, base_url="http://localhost") as client:
                        await self.check_protocol(client)
                finally:
                    remote.board.child.stdin.close()
                    await remote.board.child.wait()

    async def check_protocol(self, client):
        request = {"jsonrpc": "2.0", "id": 1, "method": "initialize",
                   "params": {"protocolVersion": "2025-06-18"}}
        self.assertEqual((await client.post("/mcp", json=request)).status_code, 401)
        client.headers["Authorization"] = "Bearer wrong"
        self.assertEqual((await client.post("/mcp", json=request)).status_code, 401)
        client.headers["Authorization"] = "Bearer " + remote.KEY
        foreign = await client.post("/mcp", json=request, headers={"Origin": "https://example.com"})
        self.assertEqual(foreign.status_code, 403)
        init = await client.post("/mcp", json=request)
        self.assertEqual(init.json()["result"]["serverInfo"]["name"], "proof-board")
        notification = {"jsonrpc": "2.0", "method": "notifications/initialized"}
        self.assertEqual((await client.post("/mcp", json=notification)).status_code, 202)
        request.update(id=2, method="tools/list", params={})
        tools = (await client.post("/mcp", json=request)).json()["result"]["tools"]
        self.assertIn("read_board", {tool["name"] for tool in tools})
        request.update(id=3, method="tools/call", params={"name": "list_pages", "arguments": {}})
        self.assertTrue((await client.post("/mcp", json=request)).json()["result"]["isError"])
