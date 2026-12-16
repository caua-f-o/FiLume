"""Scanner eSCL de teste (usado por tests/escl.rs).

Uso: python3 escl_server.py <porta-arquivo>  — escolhe uma porta livre e a grava no arquivo.
Comportamento pelas variáveis de ambiente:
  ESCL_ADF=loaded|empty|jam      estado do alimentador
  ESCL_PAGES=3                   folhas no alimentador
  ESCL_BUSY_POSTS=0              quantos POST /ScanJobs respondem 503 antes de aceitar
  ESCL_PULL_503=2                quantos 503 antes de cada folha ("puxando")
  ESCL_GLITCH_404=0              1 = o 1º NextDocument responde 404 antes de puxar a folha
  ESCL_STRICT=1                  trabalho anterior ainda aberto deixa o scanner ocupado (503)
O registro de chamadas vai para <porta-arquivo>.log (uma linha por pedido).
"""
import http.server, io, os, sys, threading
from PIL import Image

PORT_FILE = sys.argv[1]
LOG = open(PORT_FILE + ".log", "a", buffering=1)
ADF = os.environ.get("ESCL_ADF", "loaded")
PAGES = int(os.environ.get("ESCL_PAGES", "3"))
BUSY_POSTS = int(os.environ.get("ESCL_BUSY_POSTS", "0"))
PULL_503 = int(os.environ.get("ESCL_PULL_503", "2"))
GLITCH = os.environ.get("ESCL_GLITCH_404", "0") == "1"
STRICT = os.environ.get("ESCL_STRICT", "1") == "1"

def jpeg(i):
    im = Image.new("RGB", (850, 1100), "white")
    for y in range(100, 1000, 40):
        for x in range(80 + 10 * i, 760, 6):
            im.putpixel((x, y), (0, 0, 0))
    b = io.BytesIO(); im.save(b, "JPEG", quality=80, dpi=(100, 100)); return b.getvalue()

CAPS = b"""<?xml version="1.0" encoding="UTF-8"?>
<scan:ScannerCapabilities xmlns:scan="http://schemas.hp.com/imaging/escl/2011/05/03" xmlns:pwg="http://www.pwg.org/schemas/2010/12/sm">
<pwg:Version>2.63</pwg:Version><pwg:MakeAndModel>Scanner de Teste eSCL</pwg:MakeAndModel>
<scan:Platen><scan:PlatenInputCaps><scan:MaxWidth>2550</scan:MaxWidth><scan:MaxHeight>3508</scan:MaxHeight></scan:PlatenInputCaps></scan:Platen>
<scan:Adf><scan:AdfSimplexInputCaps><scan:MaxWidth>2550</scan:MaxWidth><scan:MaxHeight>4200</scan:MaxHeight></scan:AdfSimplexInputCaps>
<scan:AdfDuplexInputCaps><scan:MaxWidth>2550</scan:MaxWidth><scan:MaxHeight>4200</scan:MaxHeight></scan:AdfDuplexInputCaps></scan:Adf>
</scan:ScannerCapabilities>"""

lock = threading.Lock()
state = {"jobs": {}, "next": 1, "busy_posts": BUSY_POSTS, "adf_left": PAGES}

class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def send(self, code, body=b"", ctype="text/xml", extra=None):
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        for k, v in (extra or {}).items(): self.send_header(k, v)
        self.end_headers(); self.wfile.write(body)
        self.close_connection = True
    def open_job(self):
        return any(not j["done"] for j in state["jobs"].values())
    def do_GET(self):
        LOG.write(f"GET {self.path}\n")
        with lock:
            if self.path == "/eSCL/ScannerCapabilities": return self.send(200, CAPS)
            if self.path == "/eSCL/ScannerStatus":
                st = "Processing" if self.open_job() else "Idle"
                adf = {"loaded": "ScannerAdfLoaded" if state["adf_left"] > 0 else "ScannerAdfEmpty",
                       "empty": "ScannerAdfEmpty", "jam": "ScannerAdfJam"}[ADF]
                body = f'<scan:ScannerStatus xmlns:scan="x" xmlns:pwg="y"><pwg:Version>2.63</pwg:Version><pwg:State>{st}</pwg:State><scan:AdfState>{adf}</scan:AdfState></scan:ScannerStatus>'
                return self.send(200, body.encode())
            parts = self.path.strip("/").split("/")
            if len(parts) == 4 and parts[1] == "ScanJobs" and parts[3] == "NextDocument":
                j = state["jobs"].get(parts[2])
                if not j or j["done"]: return self.send(404)
                if GLITCH and not j["glitched"]:
                    j["glitched"] = True; return self.send(404)
                if j["left"] <= 0:
                    j["done"] = True; return self.send(404)
                if j["wait"] < PULL_503:
                    j["wait"] += 1; return self.send(503)
                j["wait"] = 0; j["left"] -= 1; j["sent"] += 1
                if j["feeder"]: state["adf_left"] -= 1
                return self.send(200, jpeg(j["sent"]), "image/jpeg")
        self.send(404)
    def do_POST(self):
        n = int(self.headers.get("Content-Length", "0")); body = self.rfile.read(n).decode()
        LOG.write(f"POST {self.path} {'Feeder' if 'Feeder' in body else 'Platen'}\n")
        with lock:
            if self.path != "/eSCL/ScanJobs": return self.send(404)
            if state["busy_posts"] > 0:
                state["busy_posts"] -= 1; return self.send(503)
            if STRICT and self.open_job(): return self.send(503)
            feeder = "<pwg:InputSource>Feeder" in body
            if feeder and (ADF != "loaded" or state["adf_left"] <= 0): return self.send(409)
            jid = str(state["next"]); state["next"] += 1
            state["jobs"][jid] = {"feeder": feeder, "left": state["adf_left"] if feeder else 1, "wait": 0, "sent": 0, "done": False, "glitched": False}
            return self.send(201, b"", extra={"Location": f"http://127.0.0.1:{self.server.server_port}/eSCL/ScanJobs/{jid}"})
    def do_DELETE(self):
        LOG.write(f"DELETE {self.path}\n")
        with lock:
            parts = self.path.strip("/").split("/")
            j = state["jobs"].get(parts[-1])
            if j: j["done"] = True; return self.send(200)
        self.send(404)

srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
open(PORT_FILE + ".tmp", "w").write(str(srv.server_port)); os.replace(PORT_FILE + ".tmp", PORT_FILE)
srv.serve_forever()
