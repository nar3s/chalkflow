"""Session-only authorization for a single owner's Gemini MCP connection."""
import base64
import hashlib
import json
import re
import secrets
import threading
import time
from urllib.parse import parse_qsl, urlencode

from starlette.responses import HTMLResponse, JSONResponse, RedirectResponse, Response
from starlette.routing import Route

GOOGLE_CALLBACK = re.compile(
    r"https://oauth-redirect(?:-sandbox|-test)?\.googleusercontent\.com/[ra]/[a-zA-Z0-9._~-]+"
)
PRIVATE = {"Cache-Control": "no-store", "Referrer-Policy": "no-referrer",
           "Content-Security-Policy": "default-src 'none'; frame-ancestors 'none'; base-uri 'none'"}


def error(reason="invalid_request", status=400):
    return JSONResponse({"error": reason}, status_code=status, headers=PRIVATE)


async def payload(request, *, registration=False):
    data = bytearray()
    async for part in request.stream():
        if len(data) + len(part) > 16384:
            raise ValueError("Oversized request")
        data.extend(part)
    if registration:
        body = json.loads(data)
        if not isinstance(body, dict):
            raise ValueError("Expected object")
        return body
    if request.headers.get("content-type", "").split(";")[0] != "application/x-www-form-urlencoded":
        raise ValueError("Expected form")
    pairs = parse_qsl(data.decode(), max_num_fields=32)
    if len(dict(pairs)) != len(pairs):
        raise ValueError("Repeated parameters")
    return dict(pairs)


class GeminiAuth:
    def __init__(self):
        self.issuer = None
        self.lock = threading.Lock()
        self.pin = None
        self.clients = {}
        self.flows = {}
        self.codes = {}
        self.access = {}
        self.refresh = {}

    def pairing_code(self):
        with self.lock:
            code = secrets.token_urlsafe(24)
            self.pin = (code, time.monotonic() + 180)
            return code

    def valid(self, auth):
        return auth.startswith("Bearer ") and self.access.get(auth[7:], 0) > time.monotonic()

    def challenge(self):
        if not self.issuer:
            return "Bearer"
        return f'Bearer resource_metadata="{self.issuer}/.well-known/oauth-protected-resource/mcp"'

    def routes(self):
        return [
            Route("/.well-known/oauth-protected-resource/mcp", self.endpoint),
            Route("/.well-known/oauth-protected-resource", self.endpoint),
            Route("/.well-known/oauth-authorization-server", self.endpoint),
            Route("/register", self.endpoint, methods=["POST"]),
            Route("/authorize", self.endpoint, methods=["GET", "POST"]),
            Route("/token", self.endpoint, methods=["POST"]),
        ]

    async def endpoint(self, request):
        base = self.issuer
        if not base or request.headers.get("host") != base.removeprefix("https://"):
            return Response(status_code=404)
        path = request.url.path
        if path.startswith("/.well-known/oauth-protected-resource"):
            return JSONResponse(dict(resource=base+"/mcp", authorization_servers=[base],
                                     scopes_supported=["mcp"], resource_name="Proof Board"))
        if path == "/.well-known/oauth-authorization-server":
            return JSONResponse(dict(
                issuer=base, authorization_endpoint=base+"/authorize",
                token_endpoint=base+"/token", registration_endpoint=base+"/register",
                response_types_supported=["code"], scopes_supported=["mcp"],
                code_challenge_methods_supported=["S256"],
                token_endpoint_auth_methods_supported=["client_secret_post", "client_secret_basic", "none"],
                grant_types_supported=["authorization_code", "refresh_token"]))
        now = time.monotonic()
        for store in (self.clients, self.flows, self.codes, self.refresh):
            for key in [k for k, (expiry, _) in store.items() if expiry <= now]:
                del store[key]
        try:
            if request.method == "GET":
                return self.start(dict(request.query_params))
            data = await payload(request, registration=path == "/register")
            if path == "/register":
                return self.register(data)
            if path == "/authorize":
                if request.headers.get("origin") != base:
                    return HTMLResponse(
                        "<h1>Sign-in source could not be verified</h1>"
                        "<p>Restart the connection in Gemini and open the new Proof Board sign-in page.</p>",
                        status_code=403, headers=PRIVATE)
                return self.approve(data)
            return self.exchange(request, data)
        except (ValueError, TypeError, RecursionError):
            return error()

    def register(self, data):
        callbacks = data.get("redirect_uris")
        method = data.get("token_endpoint_auth_method", "client_secret_basic")
        if not isinstance(callbacks, list) or not callbacks or not all(
            GOOGLE_CALLBACK.fullmatch(uri) for uri in callbacks
        ):
            return error("invalid_redirect_uri")
        if method not in ("none", "client_secret_post", "client_secret_basic"):
            return error("invalid_client_metadata")
        if len(self.clients) >= 128:
            return error("temporarily_unavailable", 429)
        client = dict(client_id=secrets.token_urlsafe(24), redirect_uris=callbacks,
                      token_endpoint_auth_method=method, response_types=["code"],
                      grant_types=["authorization_code", "refresh_token"])
        if method != "none":
            client["client_secret"] = secrets.token_urlsafe(32)
            client["client_secret_expires_at"] = 0
        self.clients[client["client_id"]] = (time.monotonic()+86400, client)
        return JSONResponse(client, status_code=201, headers=PRIVATE)

    def start(self, data):
        _, client = self.clients.get(data.get("client_id"), (0, {}))
        if (data.get("redirect_uri") not in client.get("redirect_uris", [])
                or data.get("response_type") != "code"
                or data.get("code_challenge_method") != "S256"
                or not re.fullmatch("[A-Za-z0-9_-]{43}", data.get("code_challenge", ""))
                or data.get("resource", self.issuer+"/mcp") != self.issuer+"/mcp"
                or data.get("scope", "mcp") != "mcp" or len(self.flows) >= 128):
            return error()
        flow = secrets.token_urlsafe(32)
        self.flows[flow] = (time.monotonic()+300, data)
        return self.form(flow)

    @staticmethod
    def form(flow, retry=False):
        # A no-referrer policy can turn a form POST's Origin into "null".
        # Send only the origin, never the authorization query string.
        headers = {**PRIVATE, "Referrer-Policy": "strict-origin"}
        notice = "<p role=alert>Code invalid or expired. Copy a fresh Gemini code and try again.</p>" if retry else ""
        return HTMLResponse(f"""<!doctype html><meta charset=utf-8><title>Proof Board</title>
        <h1>Connect Gemini to Proof Board</h1>
        {notice}
        <p>While sharing is enabled, Gemini can read, draw, erase and save board content.
        Stop the tunnel to revoke this session.</p>
        <p>Only proceed if you just started this connection in Gemini.
        Click <b>Copy Gemini code</b> in Proof Board Remote, then paste it below within three minutes.</p>
        <form method="post" action="/authorize">
        <input type="hidden" name="flow" value="{flow}">
        <input type="password" name="pin" autocomplete="off" required aria-label="One-time code">
        <button>Allow Gemini</button></form>""", headers=headers, status_code=403 if retry else 200)

    def approve(self, data):
        flow = data.get("flow")
        if flow not in self.flows:
            return HTMLResponse("<h1>Sign-in expired</h1><p>Restart the connection in Gemini.</p>",
                                status_code=400, headers=PRIVATE)
        with self.lock:
            if not self.pin or self.pin[1] <= time.monotonic() or not secrets.compare_digest(
                self.pin[0].encode(), data.get("pin", "").strip().encode()
            ):
                return self.form(flow, retry=True)
            self.pin = None
        _, params = self.flows.pop(flow)
        code = secrets.token_urlsafe(32)
        self.codes[code] = (time.monotonic()+90, params)
        query = urlencode({"code": code, "state": params.get("state", "")})
        return RedirectResponse(params["redirect_uri"]+"?"+query, status_code=303, headers=PRIVATE)

    def exchange(self, request, data):
        auth = request.headers.get("authorization", "")
        if auth.startswith("Basic "):
            client_id, secret = base64.b64decode(auth[6:], validate=True).decode().split(":", 1)
            method = "client_secret_basic"
        else:
            client_id, secret = data.get("client_id"), data.get("client_secret", "")
            method = "client_secret_post" if secret else "none"
        _, client = self.clients.get(client_id, (0, {}))
        if method != client.get("token_endpoint_auth_method") or not secrets.compare_digest(
            client.get("client_secret", ""), secret
        ):
            return error("invalid_client", 401)
        if data.get("resource", self.issuer+"/mcp") != self.issuer+"/mcp":
            return error("invalid_target")
        grant = data.get("grant_type")
        if grant == "authorization_code":
            _, params = self.codes.pop(data.get("code"), (0, {}))
            verifier = data.get("code_verifier", "")
            if not re.fullmatch(r"[a-zA-Z0-9._~-]{43,128}", verifier):
                return error("invalid_grant")
            digest = hashlib.sha256(verifier.encode()).digest()
            challenge = base64.urlsafe_b64encode(digest).decode().rstrip("=")
            if (params.get("client_id") != client_id or params.get("redirect_uri") != data.get("redirect_uri")
                    or not secrets.compare_digest(params.get("code_challenge", ""), challenge)):
                return error("invalid_grant")
        elif grant == "refresh_token":
            token = data.get("refresh_token")
            if self.refresh.get(token, (0, None))[1] != client_id:
                return error("invalid_grant")
            del self.refresh[token]
        else:
            return error("unsupported_grant_type")
        access, refresh = secrets.token_urlsafe(32), secrets.token_urlsafe(32)
        now = time.monotonic()
        self.access = {k: v for k, v in self.access.items() if v > now}
        self.access[access] = now+3600
        self.refresh[refresh] = (now+86400, client_id)
        return JSONResponse(dict(access_token=access, token_type="Bearer", expires_in=3600,
                                 scope="mcp", refresh_token=refresh), headers=PRIVATE)
