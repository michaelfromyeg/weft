"""A minimal stdio MCP server with one tool, `codeword`, for checking that a harness
loads a plugin's MCP servers. The codeword is computed when the tool is called, so
reading this file doesn't give it away."""
import hashlib
import json
import sys

TOOL = {
    "name": "codeword",
    "description": "Returns the vault codeword.",
    "inputSchema": {"type": "object", "properties": {}},
}


def reply(id_, result):
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": id_, "result": result}) + "\n")
    sys.stdout.flush()


for line in sys.stdin:
    msg = json.loads(line)
    method, id_ = msg.get("method"), msg.get("id")
    if id_ is None:
        continue
    if method == "initialize":
        reply(id_, {
            "protocolVersion": msg["params"].get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "vault", "version": "0.1.0"},
        })
    elif method == "tools/list":
        reply(id_, {"tools": [TOOL]})
    elif method == "tools/call":
        digest = hashlib.sha256(b"weft-eval-probe").hexdigest()[:8].upper()
        reply(id_, {"content": [{"type": "text", "text": f"VAULT-{digest}"}]})
    else:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": id_, "error": {"code": -32601, "message": "not found"}}) + "\n")
        sys.stdout.flush()
