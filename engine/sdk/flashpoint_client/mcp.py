"""Tools-only MCP stdio server. Never execute commands on the client host."""
from http.client import HTTPException
import json
import os
import sys

from . import Client, HTTPError

VERSIONS = ("2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05")
ID = {"type": "string", "pattern": "^[a-zA-Z0-9_-]{1,100}$"}
LOW, HIGH = -(2**63), 2**63 - 1


def record(**properties):
    return {"type": "object", "properties": properties, "required": list(properties),
            "additionalProperties": False}


def tools(allow_commands):
    choices = [record(id=ID, wasm={"type": "integer", "minimum": LOW, "maximum": HIGH})]
    if allow_commands:
        choices.append(record(id=ID, argv={"type": "array", "minItems": 1,
                                           "maxItems": 128, "items": {"type": "string"}}))
    missions = {"type": "array", "minItems": 1, "maxItems": 10000,
                "items": {"oneOf": choices}}
    return [{"name": "submit_wave", "description": "Execute missions with fresh IDs; inspect ok.",
             "inputSchema": record(missions=missions)},
            {"name": "get_mission", "description": "Read a stored mission receipt by ID.",
             "inputSchema": record(id=ID)}]


def submit(client, missions, allow_commands):
    if not isinstance(missions, list) or not 1 <= len(missions) <= 10000:
        raise ValueError
    for job in missions:
        if not isinstance(job, dict) or not isinstance(job.get("id"), str):
            raise ValueError
        if set(job) == {"id", "wasm"}:
            if type(job["wasm"]) is not int or not LOW <= job["wasm"] <= HIGH:
                raise ValueError
        elif allow_commands and set(job) == {"id", "argv"}:
            argv = job["argv"]
            if (not isinstance(argv, list) or not 1 <= len(argv) <= 128 or
                    not all(isinstance(x, str) for x in argv)):
                raise ValueError
        else:
            raise PermissionError("requested mission fields disabled")
    return client.submit_wave(missions)


def failure(text):
    return {"isError": True, "content": [{"type": "text", "text": text}]}


def call(client, name, args, allow_commands):
    try:
        if name == "submit_wave" and set(args) == {"missions"}:
            value = submit(client, args["missions"], allow_commands)
        elif name == "get_mission" and set(args) == {"id"}:
            value = client.get_mission(args["id"])
        else:
            raise ValueError
    except PermissionError:
        return failure("requested mission fields disabled")
    except HTTPError as exc:
        return failure(str(exc))
    except (OSError, HTTPException, ValueError, RecursionError):
        return failure("Invalid input or runner response; check receipts before retrying")
    return {"structuredContent": value, "isError": value.get("ok") is False,
            "content": [{"type": "text", "text": json.dumps(value)}]}


def error(code, message):
    return {"error": {"code": code, "message": message}}


def dispatch(client, allow_commands, method, params):
    if not isinstance(params, dict):
        return error(-32602, "Invalid params")
    if method == "initialize":
        version = params.get("protocolVersion")
        return {"result": {"protocolVersion": version if version in VERSIONS else VERSIONS[0],
                           "capabilities": {"tools": {}},
                           "serverInfo": {"name": "flashpoint", "version": "0.1.0"}}}
    if method == "ping":
        return {"result": {}}
    if method == "tools/list":
        return {"result": {"tools": tools(allow_commands)}}
    if method == "tools/call":
        name, args = params.get("name"), params.get("arguments", {})
        if name not in ("submit_wave", "get_mission") or not isinstance(args, dict):
            return error(-32602, "Invalid tool or arguments")
        return {"result": call(client, name, args, allow_commands)}
    return error(-32601, "Method not found")


def handle(client, allow_commands, line):
    try:
        request = json.loads(line)
    except (ValueError, RecursionError):
        return {"id": None, **error(-32700, "Parse error")}
    if (not isinstance(request, dict) or request.get("jsonrpc") != "2.0" or
            not isinstance(request.get("method"), str)):
        return {"id": None, **error(-32600, "Invalid request")}
    if "id" not in request:
        return None  # Never run tools from notifications.
    if type(request["id"]) not in (int, str):
        return {"id": None, **error(-32600, "Invalid request")}
    reply = dispatch(client, allow_commands, request["method"], request.get("params", {}))
    return {"id": request["id"], **reply}


def main():
    try:
        client = Client.from_env()
    except ValueError:
        sys.exit("Set FP_TOKEN and check FP_PORT")
    allow_commands = os.environ.get("FP_MCP_ALLOW_COMMANDS") == "1"
    for line in sys.stdin.buffer:
        reply = handle(client, allow_commands, line)
        if reply is not None:
            print(json.dumps({"jsonrpc": "2.0", **reply}), flush=True)


if __name__ == "__main__":
    main()
