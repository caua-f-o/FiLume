#!/usr/bin/env python3
"""Empacota os pesos de um modelo ncnn para distribuição:
  * blocos "com marca" (ModelBin::load tipo 0) ainda em fp32 viram fp16
    (marca 0x01306B47), que o ncnn lê nativamente;
  * blocos repetidos são guardados uma vez só: o BiRefNet roda o mesmo
    backbone duas vezes (imagem inteira e metade), e o grafo do ncnn tem as
    camadas em dobro com os mesmos pesos.
Formato de saída (lido por core/upscale/engine.cpp, flu_open):
  "FLUWDDP1" · u64 tamanho final · registros até o fim:
    u8 0 · u64 n · n bytes           (copia os bytes)
    u8 1 · u64 n · u64 origem        (repete n bytes já escritos a partir de origem)
Uso: packbin.py <modelo.param> <entrada.bin> <saída.bin>"""
import struct, sys
import numpy as np

FP16 = 0x01306B47

def params(tokens):
    d = {}
    for t in tokens:
        k, _, v = t.partition("=")
        if k.lstrip("-").isdigit() and not k.startswith("-233"):
            d[int(k)] = v
    return d

def iv(d, k, default=0):
    return int(float(d.get(k, default)))

def loads(kind, p):
    """Sequência de leituras do ModelBin: (tipo, número de floats)."""
    if kind in ("Convolution", "ConvolutionDepthWise", "Deconvolution", "DeformableConv2D"):
        out = [(0, iv(p, 6))]
        if iv(p, 5): out.append((1, iv(p, 0)))
        return out
    if kind == "InnerProduct":
        out = [(0, iv(p, 2))]
        if iv(p, 1): out.append((1, iv(p, 0)))
        return out
    if kind == "LayerNorm":
        return [(1, iv(p, 0)), (1, iv(p, 0))] if iv(p, 2, 1) else []
    if kind == "BatchNorm":
        return [(1, iv(p, 0))] * 4
    if kind == "MemoryData":
        n = 1
        for k in (0, 1, 11, 2):
            n *= max(1, iv(p, k))
        return [(1, n)]
    if kind == "Gemm":
        M, N, K = iv(p, 7), iv(p, 8), iv(p, 9)
        out = []
        if iv(p, 4): out.append((0, M * K))
        if iv(p, 5): out.append((0, N * K))
        bt = iv(p, 10)
        if iv(p, 6) and bt != -1:
            out.append((0, {0: 1, 1: M, 2: M, 3: M * N, 4: N}[bt]))
        return out
    if kind in ("Embed", "Scale", "PReLU", "Bias", "MultiHeadAttention", "GroupNorm", "InstanceNorm", "RMSNorm",
                "Convolution1D", "Convolution3D", "Deconvolution1D", "Deconvolution3D", "LSTM", "GRU", "RNN"):
        sys.exit(f"camada com pesos não tratada: {kind}")
    return []

def pack(blocks):
    """blocks: lista de bytes na ordem do arquivo -> formato FLUWDDP1"""
    total = sum(len(b) for b in blocks)
    out = bytearray(b"FLUWDDP1" + struct.pack("<Q", total))
    seen, off, raw, dup = {}, 0, bytearray(), 0
    def flush():
        nonlocal raw
        if raw:
            out.extend(b"\0" + struct.pack("<Q", len(raw)) + raw); raw = bytearray()
    for b in blocks:
        key = hash(bytes(b)) if len(b) >= 4096 else None
        if key is not None and key in seen and data_at(seen[key], len(b)) == b:
            flush(); out.extend(b"\1" + struct.pack("<QQ", len(b), seen[key])); dup += len(b)
        else:
            if key is not None: seen.setdefault(key, off)
            raw.extend(b)
        off += len(b)
        full.extend(b)
    flush()
    return out, dup

full = bytearray()
def data_at(o, n):
    return bytes(full[o:o + n])

def main(param, src, dst):
    lines = open(param, encoding="utf-8").read().split("\n")
    data = open(src, "rb").read()
    pos, blocks, conv, kept = 0, [], 0, 0
    for line in lines[2:]:
        t = line.split()
        if not t:
            continue
        kind, nin, nout = t[0], int(t[2]), int(t[3])
        p = params(t[4 + nin + nout:])
        for typ, n in loads(kind, p):
            if typ == 1:
                blocks.append(data[pos:pos + 4 * n]); pos += 4 * n
                continue
            tag = struct.unpack_from("<I", data, pos)[0]
            if tag == FP16:
                size = 4 + ((2 * n + 3) // 4) * 4
                blocks.append(data[pos:pos + size]); pos += size; kept += 1
            elif tag == 0:
                f = np.frombuffer(data, np.float32, n, pos + 4)
                h = f.astype(np.float16).tobytes()
                h += b"\0" * ((4 - len(h) % 4) % 4)
                blocks.append(struct.pack("<I", FP16) + h); pos += 4 + 4 * n; conv += 1
            else:
                sys.exit(f"marca de pesos não tratada {tag:#x} em {t[1]}")
    if pos != len(data):
        sys.exit(f"leitura incompleta: {pos} de {len(data)} bytes (estrutura não reconhecida)")
    out, dup = pack(blocks)
    open(dst, "wb").write(out)
    print(f"{conv} blocos convertidos para fp16, {kept} já estavam; {dup / 1e6:.1f} MB repetidos; "
          f"{len(data) / 1e6:.1f} MB -> {len(out) / 1e6:.1f} MB")

if __name__ == "__main__":
    main(*sys.argv[1:4])
