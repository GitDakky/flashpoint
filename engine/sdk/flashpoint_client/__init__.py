"""Synchronous loopback client for Flashpoint v2."""
from http.client import HTTPConnection
import json
import os
import re
from typing import Mapping, Optional


class HTTPError(Exception):
    def __init__(self, status: int):
        self.status = status
        super().__init__(f"Flashpoint HTTP {status}")


class Client:
    def __init__(self, port: int, token: str, timeout: float = 3600):
        if type(port) is not int or not 1 <= port <= 65535:
            raise ValueError("invalid FP_PORT")
        if not isinstance(token, str) or not re.fullmatch(r"[!-~]{32,}", token):
            raise ValueError("invalid FP_TOKEN")
        self._port = port
        self._auth = "Bearer " + token
        self._timeout = timeout

    @classmethod
    def from_env(cls, env: Optional[Mapping[str, str]] = None) -> "Client":
        env = os.environ if env is None else env
        return cls(int(env.get("FP_PORT", "2880")), env.get("FP_TOKEN", ""))

    def submit_wave(self, missions: list[dict]) -> dict:
        """Return the wave envelope; inspect ok even on HTTP success."""
        body = json.dumps(missions, separators=(",", ":"), ensure_ascii=False,
                          allow_nan=False).encode()
        return self._request("POST", "/v2/waves", body)

    def get_mission(self, id: str) -> dict:
        if not isinstance(id, str) or not re.fullmatch(r"[a-zA-Z0-9_-]{1,100}", id):
            raise ValueError("invalid mission ID")
        return self._request("GET", f"/v2/missions/{id}")

    def _request(self, method, path, body=None):
        conn = HTTPConnection("127.0.0.1", self._port, timeout=self._timeout)
        try:
            conn.request(method, path, body, {"Authorization": self._auth,
                                              "Content-Type": "application/json"})
            response = conn.getresponse()
            if response.status != 200:
                raise HTTPError(response.status)
            data = response.read(16_777_217)
            if len(data) > 16_777_216:
                raise ValueError("response too large")
            result = json.loads(data)
            if not isinstance(result, dict):
                raise ValueError("invalid response")
            return result
        finally:
            conn.close()
