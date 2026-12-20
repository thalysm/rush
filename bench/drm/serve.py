"""Servidor de teste do caminho protegido (PlayReady) do Rush.

Serve as páginas desta pasta em http://127.0.0.1:PORTA/ e responde
POST /echo devolvendo o corpo recebido como veio, com os cabeçalhos do
pedido em `X-Echo-<nome>`: a página confere que corpo binário e cabeçalhos
passam intactos pela rede do Rush (o mesmo caminho do POST da licença).

    python bench/drm/serve.py [porta]
    cargo run -p rush -- http://127.0.0.1:8123/playready.html
"""

import http.server
import os
import sys

ROOT = os.path.dirname(os.path.abspath(__file__))


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *a, **kw):
        super().__init__(*a, directory=ROOT, **kw)

    def do_POST(self):
        if self.path != "/echo":
            self.send_error(404)
            return
        n = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(min(n, 1 << 20))
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(len(body)))
        for k in ("Content-Type", "SOAPAction"):
            v = self.headers.get(k)
            if v is not None:
                self.send_header("X-Echo-" + k, v)
        self.end_headers()
        self.wfile.write(body)

    def end_headers(self):
        self.send_header("Cache-Control", "no-store")
        super().end_headers()


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8123
    http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
