#!/usr/bin/env python3
"""Teste de precisão do "Dividir" do FiMotion (núcleo C++ / FFmpeg).

Gera vídeos sintéticos (vários codecs, contêineres, GOP aberto/fechado,
10 bits, VFR, lista de edição, TS com tempo inicial), divide em cortes
escolhidos em quadros quaisquer (no quadro-chave, logo antes, logo depois, no
meio do GOP, perto do início e do fim) e confere, quadro a quadro:
  - cada parte tem exatamente os quadros [início, fim) do original (nenhum
    a mais, nenhum a menos, nenhum repetido);
  - cada quadro é o quadro certo (comparado com o original e os vizinhos);
    os copiados são idênticos; os recodificados têm PSNR alto;
  - nenhuma parte tem erro de decodificação;
  - o áudio acompanha o vídeo.

Uso: FILUME_FFMPEG=<libs do FFmpeg> tools/test_vsplit.py <pasta de trabalho> [--long]
Precisa do ffmpeg/ffprobe do sistema (para gerar e conferir) e de
target/debug/examples/vsplit (cargo build -p filume-core --example vsplit).
"""
import json, os, subprocess, sys, time
import numpy as np

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TOOL = os.environ.get("VSPLIT_TOOL") or os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "debug", "examples", "vsplit")
W, H = 96, 54


def sh(cmd, **kw):
    r = subprocess.run(cmd, capture_output=True, **kw)
    if r.returncode != 0:
        raise RuntimeError(f"{' '.join(cmd)}\n{r.stderr.decode(errors='replace')[-2000:]}")
    return r.stdout


def gen(path, args, dur):
    if not os.path.exists(path):
        sh(["ffmpeg", "-v", "error", "-y"] + args + ["-t", str(dur), path])
    return path


def start_time(path):
    j = json.loads(sh(["ffprobe", "-v", "error", "-show_entries", "format=start_time", "-of", "json", path]))
    return float(j["format"].get("start_time", 0) or 0)


def frame_times(path):
    out = sh(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "frame=pts_time,best_effort_timestamp_time,key_frame",
              "-of", "csv=p=0", path]).decode()
    t, keys = [], []
    for line in out.split("\n"):
        f = [x for x in line.strip().split(",") if x != ""]
        if len(f) < 2:
            continue
        key = int(f[0])
        ts = [float(x) for x in f[1:] if x not in ("N/A",)]
        t.append(ts[0] if ts else np.nan)  # AVI: quadro sem tempo, interpolado abaixo
        keys.append(key)
    t = np.array(t)
    bad = np.isnan(t)
    if bad.any() and (~bad).sum() >= 2:
        idx = np.arange(len(t))
        t[bad] = np.interp(idx[bad], idx[~bad], t[~bad])
    return t, np.array(keys)


def packet_keys(path):
    out = sh(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time,flags", "-of", "csv=p=0", path]).decode()
    ks = []
    for line in out.split("\n"):
        f = line.strip().split(",")
        if len(f) >= 2 and "K" in f[1] and f[0] not in ("N/A", ""):
            ks.append(float(f[0]))
    return sorted(ks)


def gray(path):
    raw = sh(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-vf",
              f"scale={W}:{H}:flags=area,format=gray", "-f", "rawvideo", "-"])
    return np.frombuffer(raw, np.uint8).reshape(-1, H, W).astype(np.float32)


# Avisos inofensivos: no H.264 com GOP aberto, a cópia que começa num quadro-chave
# não IDR pede para descartar referências de antes do corte, que não existem na
# parte (o mesmo acontece ao abrir o original nesse ponto). Os quadros saem certos.
BENIGN = ("mmco: unref short failure",)


def decode_errors(path):
    r = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-f", "null", "-"], capture_output=True)
    lines = r.stderr.decode(errors="replace").strip().split("\n")
    return "\n".join(l for l in lines if l.strip() and not any(b in l for b in BENIGN))


def durations(path):
    j = json.loads(sh(["ffprobe", "-v", "error", "-show_entries", "stream=codec_type,duration,start_time", "-of", "json", path]))
    d = {}
    for s in j["streams"]:
        if s.get("duration") not in (None, "N/A"):
            d.setdefault(s["codec_type"], float(s["duration"]))
    return d


def psnr(mse):
    return 99.0 if mse <= 1e-9 else 10 * np.log10(255.0 ** 2 / mse)


def check(name, src, cuts, mode="exato", min_psnr=30.0):
    work = os.path.join(os.path.dirname(src), "out-" + name + "-" + mode)
    sh(["rm", "-rf", work])
    os.makedirs(work)
    info = json.loads(sh([TOOL, "probe", src]))
    t0 = time.time()
    out = sh([TOOL, "run", src, work, mode] + [f"{c:.6f}" for c in cuts]).decode()
    elapsed = time.time() - t0
    parts = [json.loads(l) for l in out.strip().split("\n")]
    st = start_time(src)
    times, _ = frame_times(src)
    rel = times - st
    sg = gray(src)
    assert len(sg) == len(rel), (len(sg), len(rel))
    problems = []
    warnings = []
    total = 0
    worst = 99.0
    exact = enc = 0
    for i, p in enumerate(parts):
        a = p["start"] / 1e6
        b = p["end"] / 1e6 if p["end"] >= 0 else 1e18
        want = np.where((rel >= a - 2e-6) & (rel < b - 2e-6))[0]
        f = os.path.join(work, p["name"])
        pg = gray(f)
        err = decode_errors(f)
        if err:
            problems.append(f"parte {i+1}: erros de decodificação: {err[:300]}")
        if len(pg) != len(want):
            # modo rápido: sem recodificar, os quadros líderes de um GOP aberto
            # junto ao corte não têm como ficar em nenhuma das partes
            (warnings if mode == "chave" and 0 < len(want) - len(pg) <= 4 else problems).append(f"parte {i+1}: {len(pg)} quadros, esperado {len(want)} (início {a:.4f}, fim {b if b < 1e17 else 'fim'})")
        n = min(len(pg), len(want))
        for k in range(n):
            j = want[k]
            m = float(np.mean((pg[k] - sg[j]) ** 2))
            q = psnr(m)
            worst = min(worst, q)
            if m < 1e-9:
                exact += 1
            else:
                enc += 1
            neigh = [float(np.mean((pg[k] - sg[x]) ** 2)) for x in (j - 1, j + 1) if 0 <= x < len(sg)]
            if q < min_psnr or (neigh and m > 0.5 * min(neigh) and m > 1e-9):
                problems.append(f"parte {i+1} quadro {k}: não é o quadro {j} do original (PSNR {q:.1f} dB, vizinhos {[round(psnr(x),1) for x in neigh]})")
                break
        # tempos: o primeiro quadro da parte começa perto de 0 (relativo ao corte)
        pt, _ = frame_times(f)
        if len(pt) and len(want):
            st_p = start_time(f)
            first = pt[0] - (st_p if st_p > 0 and f.endswith((".ts", ".m2ts")) else 0)
            exp = rel[want[0]] - a
            if abs(first - exp) > 0.002 and not f.endswith((".ts", ".m2ts")):
                problems.append(f"parte {i+1}: primeiro quadro em {first:.4f}s, esperado {exp:.4f}s")
        d = durations(f)
        if "audio" in d and "video" in d and abs(d["audio"] - d["video"]) > (0.2 if mode == "chave" else 0.08):
            problems.append(f"parte {i+1}: áudio {d['audio']:.3f}s × vídeo {d['video']:.3f}s")
        total += len(pg)
    if total != len(rel) and mode == "exato":
        problems.append(f"total de quadros {total} ≠ {len(rel)} do original")
    status = "OK " if not problems else "ERRO"
    print(f"{status} {name:22s} {mode:6s} {info['method']:6s} {info['vcodec']:6s}→.{info['ext_exact'] if mode=='exato' else info['ext_fast']:4s} "
          f"{len(parts)} partes · {total}/{len(rel)} quadros · copiados {exact} recodificados {enc} · pior PSNR {worst:.1f} dB · {elapsed:.1f}s")
    for pr in problems[:8]:
        print("     -", pr)
    if warnings:
        print(f"     aviso: {len(warnings)} parte(s) sem até 4 quadros líderes de GOP aberto junto ao corte (modo rápido)")
    return not problems


def pick_cuts(src, n_rel_frames=None):
    """Cortes em quadros: no quadro-chave, ±1 quadro, meio do GOP, perto do início e do fim."""
    st = start_time(src)
    times, _ = frame_times(src)
    rel = times - st
    keys = [k - st for k in packet_keys(src)]
    keys = [k for k in keys if k > 0.5 and k < rel[-1] - 0.5]
    idx = lambda t: int(np.argmin(np.abs(rel - t)))
    c = set()
    c.add(rel[1])                     # logo depois do início
    if len(keys) >= 4:
        k = idx(keys[1]); c.add(rel[k])          # no quadro-chave
        k = idx(keys[2]); c.add(rel[k - 1])      # quadro antes do chave
        k = idx(keys[3]); c.add(rel[k + 1])      # quadro depois do chave
    c.add(rel[len(rel) // 2 + 3])     # meio
    c.add(rel[int(len(rel) * 0.7)])
    c.add(rel[-2])                    # penúltimo quadro
    return sorted(c)


def main():
    work = os.path.abspath(sys.argv[1])
    os.makedirs(work, exist_ok=True)
    long = "--long" in sys.argv
    tsrc = lambda r, s="640x360": ["-f", "lavfi", "-i", f"testsrc2=size={s}:rate={r}"]
    sine = ["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"]
    J = lambda n: os.path.join(work, n)
    S = {}
    S["h264-mp4"] = gen(J("h264.mp4"), tsrc(30) + sine + ["-c:v", "libx264", "-g", "90", "-bf", "3", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"], 30)
    S["h264-gopaberto-mkv"] = gen(J("h264open.mkv"), tsrc(25) + sine + ["-c:v", "libx264", "-x264-params", "keyint=75:open-gop=1:bframes=3:b-pyramid=normal",
                                                                         "-pix_fmt", "yuv420p", "-c:a", "libopus", "-shortest"], 30)
    S["hevc10-mov"] = gen(J("hevc10.mov"), tsrc("30000/1001") + sine + ["-c:v", "libx265", "-pix_fmt", "yuv420p10le", "-tag:v", "hvc1",
                                                                        "-x265-params", "keyint=60:log-level=error", "-c:a", "aac", "-shortest"], 30)
    S["hevc-mkv"] = gen(J("hevc.mkv"), tsrc(24) + sine + ["-c:v", "libx265", "-x265-params", "keyint=48:open-gop=1:log-level=error", "-c:a", "aac", "-shortest"], 25)
    S["h264-ts"] = gen(J("h264.ts"), tsrc(50) + sine + ["-c:v", "libx264", "-g", "100", "-bf", "2", "-c:a", "mp2", "-shortest"], 20)
    S["h264-baseline-mp4"] = gen(J("baseline.mp4"), tsrc(30) + sine + ["-c:v", "libx264", "-profile:v", "baseline", "-g", "60", "-c:a", "aac", "-shortest"], 20)
    S["h264-vfr-mp4"] = gen(J("vfr.mp4"), ["-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30:duration=8", "-f", "lavfi", "-i",
                                            "testsrc2=size=640x360:rate=60:duration=8", "-filter_complex", "[0:v][1:v]concat=n=2:v=1[v]",
                                            "-map", "[v]", "-fps_mode", "vfr", "-c:v", "libx264", "-g", "100"], 16)
    if not os.path.exists(J("editlist.mp4")):
        sh(["ffmpeg", "-v", "error", "-y", "-ss", "1.37", "-i", S["h264-mp4"], "-c", "copy", "-t", "20", J("editlist.mp4")])
    S["h264-listaedicao-mp4"] = J("editlist.mp4")
    S["vp9-webm"] = gen(J("vp9.webm"), tsrc(30, "320x180") + sine + ["-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8", "-g", "60",
                                                                     "-c:a", "libopus", "-shortest"], 12)
    S["mpeg4-avi"] = gen(J("mpeg4.avi"), tsrc(25) + sine + ["-c:v", "mpeg4", "-bf", "2", "-g", "50", "-q:v", "3", "-c:a", "libmp3lame", "-shortest"], 12)
    S["mjpeg-mov"] = gen(J("mjpeg.mov"), tsrc(25) + sine + ["-c:v", "mjpeg", "-q:v", "3", "-c:a", "aac", "-shortest"], 8)
    ok = True
    for name, src in S.items():
        cuts = pick_cuts(src)
        ok &= check(name, src, cuts)
    # cortes nos quadros-chave (sem recodificar)
    for name in ("h264-mp4", "hevc10-mov", "h264-ts"):
        src = S[name]
        work_cuts = pick_cuts(src)
        ok &= check(name, src, work_cuts, mode="chave")
    if long:
        src = gen(J("longo.mp4"), tsrc(30) + sine + ["-c:v", "libx264", "-preset", "ultrafast", "-g", "250", "-bf", "3", "-c:a", "aac", "-shortest"], 3600)
        print(f"vídeo longo: {os.path.getsize(src)/1e6:.0f} MB, 1 h")
        times, _ = frame_times(src)
        rel = times - start_time(src)
        cuts = [rel[int(len(rel) * f)] for f in (0.137, 0.402, 0.6666, 0.9013)]
        ok &= check("longo-1h-mp4", src, cuts)
    print("TUDO OK" if ok else "HÁ ERROS")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
