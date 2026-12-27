"""Serve a folder like GitHub serves releases: release_server.py FOLDER VERSION PORT_FILE"""

import http.server
import pathlib
import socketserver
import sys

folder, version, port_file = pathlib.Path(sys.argv[1]), sys.argv[2], pathlib.Path(sys.argv[3])


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        path = self.path
        file = folder / path.rsplit("/", 1)[-1]
        if path == "/latest":
            self.redirect(f"/tag/{version}")
        elif path.startswith("/latest/download/"):
            self.redirect(f"/download/{version}/{file.name}")
        elif path == f"/tag/{version}":
            self.reply(b"release page")
        elif path.startswith(f"/download/{version}/") and file.is_file():
            self.reply(file.read_bytes())
        else:
            self.send_error(404)

    do_HEAD = do_GET

    def redirect(self, to):
        self.send_response(302)
        self.send_header("Location", to)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def reply(self, body):
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.command == "GET":
            self.wfile.write(body)

    def log_message(self, *_):
        pass


# Not HTTPServer: that looks up the name of its address, which can take very long on macOS.
server = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Handler)
server.daemon_threads = True
port_file.write_text(str(server.server_address[1]))
server.serve_forever()
