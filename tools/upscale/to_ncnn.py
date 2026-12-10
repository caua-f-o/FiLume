#!/usr/bin/env python3
# Exporta as redes de super-resolução (pesos publicados em PyTorch) para o
# formato do ncnn (.param + .bin) sem depender do pnnx: as duas arquiteturas
# são simples (convoluções, LeakyReLU/PReLU, concatenação, soma, ampliação
# "nearest" e pixel shuffle), então o grafo é escrito diretamente.
#
# Uso: to_ncnn.py <x4plus|anime|general> <pesos.pth> <saída sem extensão> [--fp16]
import struct
import sys

import numpy as np
import torch

sys.path.insert(0, __file__.rsplit("/", 1)[0])
import archs  # noqa: E402

FP16_TAG = 0x01306B47


class Graph:
    def __init__(self, fp16):
        self.fp16 = fp16
        self.layers = []  # [tipo, nome, entradas, saídas, params]
        self.bin = bytearray()
        self.n = 0
        self.names = {}

    def blob(self):
        self.n += 1
        return f"b{self.n}"

    def name(self, kind):
        i = self.names.get(kind, 0)
        self.names[kind] = i + 1
        return f"{kind}_{i}"

    def add(self, kind, ins, params="", nout=1):
        outs = [self.blob() for _ in range(nout)]
        self.layers.append([kind, self.name(kind.lower()), list(ins), outs, params])
        return outs[0] if nout == 1 else outs

    def weights(self, arr, tagged):
        a = np.ascontiguousarray(arr.detach().cpu().numpy().astype(np.float32)).ravel()
        if tagged and self.fp16:
            self.bin += struct.pack("<I", FP16_TAG) + a.astype(np.float16).tobytes()
            if len(self.bin) % 4:
                self.bin += b"\0" * (4 - len(self.bin) % 4)
        else:
            if tagged:
                self.bin += struct.pack("<I", 0)
            self.bin += a.tobytes()

    def input(self):
        b = "in0"
        self.layers.append(["Input", "in0", [], [b], ""])
        return b

    def conv(self, x, c, leaky=None):
        w = c.weight
        o, i, kh, kw = w.shape
        p = f"0={o} 1={kw} 11={kh} 2=1 12=1 3=1 13=1 4={kw // 2} 14={kh // 2} 5=1 6={w.numel()}"
        if leaky is not None:
            p += f" 9=2 -23310=1,{leaky:g}"
        y = self.add("Convolution", [x], p)
        self.weights(w, True)
        self.weights(c.bias, False)
        return y

    def prelu(self, x, m):
        y = self.add("PReLU", [x], f"0={m.weight.numel()}")
        self.weights(m.weight, False)
        return y

    def cat(self, xs):
        return self.add("Concat", xs, "0=0")

    def mul(self, x, s):
        return self.add("BinaryOp", [x], f"0=2 1=1 2={s:g}")

    def addb(self, a, b):
        return self.add("BinaryOp", [a, b], "0=0")

    def up(self, x, s):
        return self.add("Interp", [x], f"0=1 1={s:.1f} 2={s:.1f}")

    def shuffle(self, x, s):
        return self.add("PixelShuffle", [x], f"0={s}")

    def output(self, x):
        # renomeia o último blob para "out0"
        for layer in self.layers:
            layer[2] = ["out0" if b == x else b for b in layer[2]]
            layer[3] = ["out0" if b == x else b for b in layer[3]]

    def text(self):
        # o ncnn exige que cada blob seja consumido uma única vez: insere Split
        uses = {}
        for layer in self.layers:
            for b in layer[2]:
                uses[b] = uses.get(b, 0) + 1
        out = []
        renames = {}
        for layer in self.layers:
            ins = []
            for b in layer[2]:
                if b in renames:
                    ins.append(renames[b].pop(0))
                else:
                    ins.append(b)
            out.append([layer[0], layer[1], ins, layer[3], layer[4]])
            for b in layer[3]:
                if uses.get(b, 0) > 1:
                    parts = [f"{b}_{k}" for k in range(uses[b])]
                    renames[b] = list(parts)
                    out.append(["Split", self.name("split"), [b], parts, ""])
        blobs = sum(len(layer[3]) for layer in out)
        lines = ["7767517", f"{len(out)} {blobs}"]
        for kind, name, ins, outs, p in out:
            lines.append(f"{kind:<24} {name:<24} {len(ins)} {len(outs)} {' '.join(ins + outs)} {p}".rstrip())
        return "\n".join(lines) + "\n"


def rrdbnet(g, net):
    lr = 0.2
    x = g.input()
    feat = g.conv(x, net.conv_first)
    h = feat
    for rrdb in net.body:
        r = h
        for rdb in (rrdb.rdb1, rrdb.rdb2, rrdb.rdb3):
            x1 = g.conv(r, rdb.conv1, lr)
            x2 = g.conv(g.cat([r, x1]), rdb.conv2, lr)
            x3 = g.conv(g.cat([r, x1, x2]), rdb.conv3, lr)
            x4 = g.conv(g.cat([r, x1, x2, x3]), rdb.conv4, lr)
            x5 = g.conv(g.cat([r, x1, x2, x3, x4]), rdb.conv5)
            r = g.addb(g.mul(x5, 0.2), r)
        h = g.addb(g.mul(r, 0.2), h)
    feat = g.addb(feat, g.conv(h, net.conv_body))
    feat = g.conv(g.up(feat, 2), net.conv_up1, lr)
    feat = g.conv(g.up(feat, 2), net.conv_up2, lr)
    out = g.conv(g.conv(feat, net.conv_hr, lr), net.conv_last)
    g.output(out)


def srvgg(g, net):
    x = g.input()
    h = x
    mods = list(net.body)
    for m in mods:
        if isinstance(m, torch.nn.Conv2d):
            h = g.conv(h, m)
        else:
            h = g.prelu(h, m)
    h = g.shuffle(h, net.upscale)
    out = g.addb(h, g.up(x, net.upscale))
    g.output(out)


def main():
    kind, pth, dst = sys.argv[1:4]
    fp16 = "--fp16" in sys.argv
    net = archs.load(kind, pth)
    g = Graph(fp16)
    with torch.no_grad():
        (srvgg if kind == "general" else rrdbnet)(g, net)
    open(dst + ".param", "w").write(g.text())
    open(dst + ".bin", "wb").write(bytes(g.bin))
    print(dst, len(g.layers), "camadas", len(g.bin), "bytes")


if __name__ == "__main__":
    main()
