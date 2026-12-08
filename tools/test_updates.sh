#!/usr/bin/env bash
# Teste de ponta a ponta do sistema de módulos/atualização, contra um servidor
# local que imita o GitHub (Range, 404, velocidade limitada).
#   tools/test_updates.sh <pasta montada (dist/FiLume)>
# Cobre: pacote inicial → instalar apps/motores (cancelar + retomar), conferir
# SHA de cada arquivo, atualização parcial (só o que mudou, arquivo removido
# some), download corrompido recusado sem mexer em nada, e migração de um
# pacote completo antigo (sem modules.json, com FiVideo.exe).
set -euo pipefail
cd "$(dirname "$0")/.."
SRC=${1:-dist/FiLume}
W=$(mktemp -d); PORT=${PORT:-8765}; BASE=http://127.0.0.1:$PORT
trap 'kill $SRV 2>/dev/null; rm -rf "$W"' EXIT

cat >"$W/server.py" <<'EOF'
import http.server, os, sys, re, time
root = sys.argv[1]; port = int(sys.argv[2]); rate = float(os.environ.get('RATE_MB', '0'))
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        p = os.path.normpath(os.path.join(root, self.path.lstrip('/')))
        if not p.startswith(root) or not os.path.isfile(p):
            self.send_response(404); self.end_headers(); return
        size = os.path.getsize(p); start = 0
        m = re.match(r'bytes=(\d+)-$', self.headers.get('Range', ''))
        if m and int(m.group(1)) < size:
            start = int(m.group(1)); self.send_response(206)
            self.send_header('Content-Range', f'bytes {start}-{size-1}/{size}')
        else:
            self.send_response(200)
        self.send_header('Content-Length', str(size - start)); self.end_headers()
        with open(p, 'rb') as f:
            f.seek(start)
            while b := f.read(1 << 16):
                if rate: time.sleep(len(b) / (rate * 1e6))
                try: self.wfile.write(b)
                except (BrokenPipeError, ConnectionResetError): return
http.server.ThreadingHTTPServer(('127.0.0.1', port), H).serve_forever()
EOF
if curl -s -o /dev/null "$BASE/"; then echo "porta $PORT já em uso"; exit 1; fi
mkdir -p "$W/srv"
RATE_MB=15 python3 "$W/server.py" "$W/srv" "$PORT" & SRV=$!; sleep 0.5

stage() { # stage <n>: cópia da pasta montada com FiMotion.exe no lugar de FiVideo.exe
  cp -a "$SRC" "$W/stage$1"; rm -f "$W/stage$1/modules.json"
  [ -f "$W/stage$1/FiVideo.exe" ] && mv "$W/stage$1/FiVideo.exe" "$W/stage$1/FiMotion.exe"; true
}
release() { # release <stage> <versão> <anterior>
  python3 tools/release.py --stage "$W/$1" --version "$2" --out "$W/srv/v$2" --previous "$3" --base-url "$BASE" | grep -E 'build|inicial'
  cp "$W/srv/v$2/filume-manifest.json" "$W/srv/"
}
e2e() { # e2e <fase> <stage> <pasta instalada> [env extra...]
  local f=$1 s=$2 d=$3; shift 3
  env "$@" FILUME_E2E=$f FILUME_E2E_STAGE="$W/$s" FILUME_INSTALL_DIR="$d" FILUME_UPDATE_BASE="$BASE" \
    cargo test -q -p filume-core --lib modules::tests::e2e -- --nocapture 2>&1 | grep -vE '^$|^running|filtered out'
}

echo "== 0.2.0: pacote inicial + instalar tudo (cancelando no meio)"
stage 1; release stage1 0.2.0 none
mkdir "$W/inst"; (cd "$W/inst" && unzip -q "$W/srv/v0.2.0/FiLume-0.2.0-win-x64.zip")
e2e 1 stage1 "$W/inst/FiLume"

echo "== 0.2.1: FiMotion mudou e um arquivo do motor de PDF saiu"
stage 2; printf v021 >>"$W/stage2/FiMotion.exe"
GONE=$(cd "$W/stage2" && find engines/naps2 -name '*.txt' | sort | head -1); rm "$W/stage2/$GONE"
release stage2 0.2.1 "$W/srv/filume-manifest.json"
e2e 2 stage2 "$W/inst/FiLume" FILUME_E2E_EXPECT=fimotion,engine-naps2 FILUME_E2E_GONE="$GONE"

echo "== 0.2.2: download corrompido"
stage 3; printf v022 >>"$W/stage3/FiMotion.exe"; rm "$W/stage3/$GONE"
release stage3 0.2.2 "$W/srv/filume-manifest.json"
python3 - "$W/srv/v0.2.2" <<'EOF'
import sys, glob
p = glob.glob(sys.argv[1] + '/fimotion-*.zip')[0]; b = bytearray(open(p, 'rb').read()); b[len(b) // 2] ^= 0xFF; open(p, 'wb').write(b)
EOF
e2e 3 stage2 "$W/inst/FiLume"

echo "== pacote completo antigo (sem modules.json, com FiVideo.exe) → 0.2.2"
release stage3 0.2.2 "$W/srv/v0.2.1/filume-manifest.json" >/dev/null   # zips determinísticos: refaz o original
cp -a "$SRC" "$W/legacy"; rm -f "$W/legacy/modules.json"
[ -f "$W/legacy/FiMotion.exe" ] && mv "$W/legacy/FiMotion.exe" "$W/legacy/FiVideo.exe"
e2e 2 stage3 "$W/legacy" FILUME_E2E_EXPECT=filume,engine-naps2,engine-heif,fipdf,engine-mpv,fimotion,engine-whisper FILUME_E2E_GONE="FiVideo.exe,$GONE"
diff <(cd "$W/stage3" && find . -type f | sort) <(cd "$W/legacy" && find . -type f ! -name modules.json | sort)
echo "OK: todos os cenários passaram"
