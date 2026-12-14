"""Exporta os modelos de restauração de rostos para TorchScript (depois o pnnx
converte para o ncnn).

  restaurar: GFPGAN v1.4 (TencentARC, Apache-2.0), arquitetura "clean" (sem as
             extensões CUDA da NVIDIA). Entrada 1×3×512×512 em [-1, 1] (RGB),
             saída igual. Ruído fixo (o salvo no modelo): resultado repetível.
  detectar:  RetinaFace MobileNet0.25 (facexlib / biubug6, MIT). Entrada
             1×3×H×W em BGR menos a média (104, 117, 123); saída única
             N×16 = [caixa(4), rosto(1, já softmax), fundo(1)... ] — ver abaixo.

Uso: export.py <pasta com os .py baixados> <GFPGANv1.4.pth> <detection_mobilenet0.25_Final.pth> <saída> [lado do detector]
"""
import os
import sys
import types

import torch
from torch import nn
from torch.nn import functional as F

src, gfp_pth, det_pth, out = sys.argv[1:5]
det_side = int(sys.argv[5]) if len(sys.argv) > 5 else 640
sys.path.insert(0, src)

# basicsr não é necessário: só o registro e a inicialização de pesos
bs = types.ModuleType("basicsr")
for name in ["basicsr.utils", "basicsr.utils.registry", "basicsr.archs", "basicsr.archs.arch_util"]:
    sys.modules[name] = types.ModuleType(name)
sys.modules["basicsr"] = bs


class _Reg:
    def register(self, *a, **k):
        return (lambda c: c) if not a or not isinstance(a[0], type) else a[0]


sys.modules["basicsr.utils.registry"].ARCH_REGISTRY = _Reg()
sys.modules["basicsr.archs.arch_util"].default_init_weights = lambda *a, **k: None

import importlib.util


def load(mod, file):
    spec = importlib.util.spec_from_file_location(mod, os.path.join(src, file))
    m = importlib.util.module_from_spec(spec)
    sys.modules[mod] = m
    spec.loader.exec_module(m)
    return m


load("stylegan2_clean_arch", "TencentARC_GFPGAN_master_gfpgan_archs_stylegan2_clean_arch.py")
code = open(os.path.join(src, "TencentARC_GFPGAN_master_gfpgan_archs_gfpganv1_clean_arch.py")).read()
code = code.replace("from .stylegan2_clean_arch", "from stylegan2_clean_arch")
gfp_mod = types.ModuleType("gfpgan_clean")
exec(compile(code, "gfpganv1_clean_arch.py", "exec"), gfp_mod.__dict__)

torch.set_grad_enabled(False)

# ---------------------------------------------------------------- restaurar
g = gfp_mod.GFPGANv1Clean(out_size=512, num_style_feat=512, channel_multiplier=2, decoder_load_path=None,
                          fix_decoder=False, num_mlp=8, input_is_latent=True, different_w=True, narrow=1,
                          sft_half=True)
g.load_state_dict(torch.load(gfp_pth, map_location="cpu")["params_ema"], strict=True)
g.eval()


class Restore(nn.Module):
    def __init__(self, g):
        super().__init__()
        self.g = g

    def forward(self, x):
        return self.g(x, return_rgb=False, randomize_noise=False)[0]


x = torch.rand(1, 3, 512, 512) * 2 - 1
r = Restore(g).eval()
ref = r(x)
torch.jit.trace(r, x).save(os.path.join(out, "restaurar.pt"))
torch.save({"x": x, "y": ref}, os.path.join(out, "restaurar-ref.pt"))

# ---------------------------------------------------------------- detectar
net = load("retinaface_net", "xinntao_facexlib_master_facexlib_detection_retinaface_net.py")


class Det(nn.Module):
    """RetinaFace (mobilenet0.25) com as três saídas juntas: N×16 =
    [dx, dy, dw, dh, p_rosto, l0x, l0y, ... l4x, l4y, 0] (ainda não decodificado;
    as âncoras ficam no C++)."""

    def __init__(self):
        super().__init__()
        from torchvision.models._utils import IntermediateLayerGetter
        self.body = IntermediateLayerGetter(net.MobileNetV1(), {"stage1": 1, "stage2": 2, "stage3": 3})
        self.fpn = net.FPN([64, 128, 256], 64)
        self.ssh1, self.ssh2, self.ssh3 = net.SSH(64, 64), net.SSH(64, 64), net.SSH(64, 64)
        self.ClassHead = net.make_class_head(fpn_num=3, inchannels=64)
        self.BboxHead = net.make_bbox_head(fpn_num=3, inchannels=64)
        self.LandmarkHead = net.make_landmark_head(fpn_num=3, inchannels=64)

    def forward(self, x):
        o = list(self.body(x).values())
        fpn = self.fpn(o)
        feats = [self.ssh1(fpn[0]), self.ssh2(fpn[1]), self.ssh3(fpn[2])]
        box = torch.cat([self.BboxHead[i](f) for i, f in enumerate(feats)], dim=1)
        cls = torch.cat([self.ClassHead[i](f) for i, f in enumerate(feats)], dim=1)
        ldm = torch.cat([self.LandmarkHead[i](f) for i, f in enumerate(feats)], dim=1)
        p = F.softmax(cls, dim=-1)[:, :, 1:2]
        return torch.cat([box, p, ldm, torch.zeros_like(p)], dim=2).reshape(-1, 16)


d = Det()
sd = torch.load(det_pth, map_location="cpu")
sd = {k.replace("module.", ""): v for k, v in sd.items()}
d.load_state_dict(sd, strict=True)
d.eval()
xd = torch.rand(1, 3, det_side, det_side) * 255 - 117
torch.jit.trace(d, xd).save(os.path.join(out, "detectar.pt"))
print("ok", ref.shape, d(xd).shape)
