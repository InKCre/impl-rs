"""Loopback services for the Rust retrieval acceptance journey."""

from contextlib import contextmanager
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import shutil
from socketserver import StreamRequestHandler, ThreadingTCPServer
from threading import Thread

WIDE_SEARCH_UID = 110999


@contextmanager
def serving(server):
    with server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def install_mail_manifest(directory, binary):
    artifact = directory / "inkcre-mail-extension"
    shutil.copy2(binary, artifact)
    manifest = directory / "mail.json"
    manifest.write_text(json.dumps({
        "schema_version": 1, "name": "inkcre/mail", "version": "0.1.0",
        "distribution": "rust_stdio", "host_sdk": "core-rs",
        "host_sdk_version": "^0.1", "protocol_version": 1,
        "executable": artifact.name, "sha256": hashlib.sha256(artifact.read_bytes()).hexdigest(),
    }))
    return manifest


class MailHandler(StreamRequestHandler):
    def write(self, data):
        self.wfile.write(data)

    def handle(self):
        self.write(b"* OK loopback IMAP\r\n")
        while line := self.rfile.readline():
            tag, command = line.rstrip(b"\r\n").split(b" ", 1)
            self.server.commands.append(command)
            status = b"OK done"
            if command == b"CAPABILITY":
                self.write(b"* CAPABILITY IMAP4rev1\r\n")
            elif command.startswith(b"LOGIN "):
                pass
            elif command.startswith(b"LIST "):
                self.write(b'* LIST (\\HasNoChildren) "/" "INBOX"\r\n')
            elif command.startswith(b"EXAMINE "):
                self.write(b"* 2 EXISTS\r\n* OK [UIDVALIDITY 73] stable\r\n")
                status = b"OK [READ-ONLY] selected"
            elif command == b'UID SEARCH TEXT "fixture search"':
                self.write(b"* SEARCH 1 2\r\n")
            elif command == b'UID SEARCH TEXT "wide match"':
                # Put the largest UID first so retaining only the tail would be wrong.
                uids = [WIDE_SEARCH_UID, *range(100000, WIDE_SEARCH_UID)]
                reply = b"* SEARCH " + b" ".join(str(uid).encode() for uid in uids) + b"\r\n"
                assert len(reply) > 64 * 1024
                for offset in range(0, len(reply), 4096):
                    self.write(reply[offset:offset + 4096])
            elif command == b"UID SEARCH CHARSET UTF-8 TEXT {6}":
                self.write(b"+ send UTF-8 search text\r\n")
                if self.rfile.readline() == "郵件\r\n".encode():
                    self.write(b"* SEARCH\r\n")
                else:
                    status = b"BAD unexpected literal"
            elif command.startswith(b'UID SEARCH TEXT "fail"'):
                status = b"NO forced search failure"
            elif command in {
                b"UID FETCH " + str(uid).encode() + b" (UID BODY.PEEK[HEADER.FIELDS (SUBJECT FROM)]<0.4096> INTERNALDATE)"
                for uid in (2, WIDE_SEARCH_UID)
            }:
                uid = command.split(b" ", 3)[2]
                header = b"Subject: Match in Mail\r\nFrom: Reader <reader@example.org>\r\n\r\n"
                prefix = (b'* 1 FETCH (UID ' + uid + b' INTERNALDATE "12-Dec-2026 10:00:00 +0000" '
                          b'BODY[HEADER.FIELDS (SUBJECT FROM)]<0> ')
                self.write(prefix + b"{" + str(len(header)).encode() + b"}\r\n" + header + b")\r\n")
            elif command == b"LOGOUT":
                self.write(b"* BYE done\r\n" + tag + b" OK done\r\n")
                return
            else:
                status = b"BAD unsupported fixture command"
            self.write(tag + b" " + status + b"\r\n")


class MailServer(ThreadingTCPServer):
    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), MailHandler)
        self.commands = []


class ModelHandler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/v1/embeddings":
            self.server.embeddings.append(request["input"])
            if self.server.fail_embeddings:
                self.send_error(500, "fixture upstream diagnostic")
                return
            response = {"data": [
                {"index": index, "embedding": [1, 0, 0]}
                for index, _ in enumerate(request["input"])
            ]}
        elif self.path == "/v1/chat/completions":
            tool_names = {tool["function"]["name"] for tool in request["tools"]}
            if tool_names == {"decide_propagation"}:
                self.server.decisions.append(request)
                calls = [self.call("decision", "decide_propagation", self.server.decision)]
            else:
                messages = [m for m in request["messages"] if m["role"] == "tool"]
                self.server.agent_replies = {
                    m["tool_call_id"]: json.loads(m["content"]) for m in messages
                }
                if "answer" in self.server.agent_replies:
                    calls = []
                elif messages:
                    calls = [self.call("answer", "submit_query_result", {"answer": "验收完成"})]
                else:
                    calls = [
                        self.call(id_, name, arguments)
                        for id_, (name, arguments) in self.server.agent_calls.items()
                    ]
            response = {"choices": [{
                "message": {"content": None if calls else "完成", "tool_calls": calls},
            }]}
        else:
            self.send_error(404)
            return
        body = json.dumps(response).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    @staticmethod
    def call(id_, name, arguments):
        return {
            "id": id_, "type": "function",
            "function": {"name": name, "arguments": json.dumps(arguments)},
        }


class ModelServer(ThreadingHTTPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), ModelHandler)
        self.embeddings = []
        self.fail_embeddings = False
        self.agent_calls = {}
        self.agent_replies = {}
        self.decision = {"weights": [], "stop": True}
        self.decisions = []

    @property
    def url(self):
        return f"http://127.0.0.1:{self.server_port}/v1"
