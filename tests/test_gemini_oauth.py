import base64
import hashlib
import re
import unittest
from urllib.parse import parse_qs, urlsplit

from starlette.applications import Starlette
from starlette.testclient import TestClient

from gemini_oauth import GeminiAuth


class GeminiTest(unittest.TestCase):
    def test_pairing(self):
        auth = GeminiAuth()
        auth.issuer = "https://board.example"
        http = TestClient(Starlette(routes=auth.routes()), base_url=auth.issuer)
        callback = "https://oauth-redirect.googleusercontent.com/r/example"
        self.assertEqual(http.post("/register",json={"redirect_uris":[callback+".evil/"]}).status_code,400)
        client = http.post("/register", json={"redirect_uris":[callback],
                           "token_endpoint_auth_method":"client_secret_post"}).json()
        verifier = "a"*48
        challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
        params = dict(client_id=client["client_id"], redirect_uri=callback, response_type="code",
                      code_challenge=challenge, code_challenge_method="S256", state="abc")
        page = http.get("/authorize", params=params)
        self.assertEqual(page.headers["referrer-policy"], "strict-origin")
        flow = re.search('name="flow" value="([^"]+)"',page.text)[1]
        headers = {"Origin":auth.issuer}
        form = {"flow":flow,"pin":"bad"}
        retry = http.post("/authorize", data=form, headers=headers)
        self.assertEqual(retry.status_code,403)
        self.assertIn("Code invalid or expired", retry.text)
        self.assertEqual(retry.headers["referrer-policy"], "strict-origin")
        form["pin"] = auth.pairing_code()
        for origin in ("null", "https://other.example"):
            denied = http.post("/authorize", data=form, headers={"Origin":origin})
            self.assertEqual(denied.status_code,403)
            self.assertIn("source could not be verified", denied.text)
        response = http.post("/authorize", data=form, headers=headers, follow_redirects=False)
        redirect = urlsplit(response.headers["location"])
        query = parse_qs(redirect.query)
        self.assertEqual(query["state"],["abc"])
        creds = dict(client_id=client["client_id"], client_secret=client["client_secret"])
        grant = dict(**creds, grant_type="authorization_code", code=query["code"][0],
                     redirect_uri=callback,code_verifier=verifier)
        tokens = http.post("/token", data=grant).json()
        self.assertTrue(auth.valid("Bearer "+tokens["access_token"]))
        self.assertEqual(http.post("/token", data=grant).status_code,400)
        refresh = dict(**creds,grant_type="refresh_token",refresh_token=tokens["refresh_token"])
        self.assertEqual(http.post("/token",data=refresh).status_code,200)
        self.assertEqual(http.post("/token",data=refresh).status_code,400)
