"""Exporta o BiRefNet para o ncnn: reescreve as partes do Swin e do decodificador com
tensores de no máximo 3 dimensões (além do lote 1), que o ncnn aceita, e troca a
convolução deformável pela torchvision.ops.DeformConv2d (vira DeformableConv2D).
Uso: export.py <pasta do modelo> <saida.pt> [tam] [--check imagem]"""
import sys, importlib.util, torch, torch.nn.functional as F, numpy as np
import torchvision
from safetensors.torch import load_file

def load(d):
    sys.path.insert(0, d)
    spec = importlib.util.spec_from_file_location("birefnet", d + "/birefnet.py")
    m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m)
    from BiRefNet_config import BiRefNetConfig
    net = m.BiRefNet(BiRefNetConfig(bb_pretrained=False)).eval()
    net.load_state_dict({k: v.float() for k, v in load_file(d + "/model.safetensors").items()})
    return m, net

def wpart(x, ws):  # (1,Hp,Wp,C) -> (1, nH*nW, ws*ws, C), mesma ordem do original
    _, Hp, Wp, C = x.shape; nH, nW = Hp // ws, Wp // ws
    x = x.reshape(1, Hp, nW, ws * C).permute(0, 2, 1, 3)
    x = x.reshape(1, nW, nH, ws * ws * C).permute(0, 2, 1, 3)
    return x.reshape(1, nH * nW, ws * ws, C)

def wrev(w, ws, Hp, Wp):
    C = w.shape[-1]; nH, nW = Hp // ws, Wp // ws
    x = w.reshape(1, nH, nW, ws * ws * C).permute(0, 2, 1, 3)
    x = x.reshape(1, nW, Hp, ws * C).permute(0, 2, 1, 3)
    return x.reshape(1, Hp, Wp, C)

def patch(m):
    def attn_forward(self, x, mask=None):  # x (1, B_, N, C)
        _, B_, N, C = x.shape; h = self.num_heads; hd = C // h
        if not hasattr(self, "rpb"):
            b = self.relative_position_bias_table[self.relative_position_index.view(-1)].view(N, N, -1)
            self.register_buffer("rpb", b.permute(2, 0, 1).reshape(h, N * N).contiguous().detach())
        qkv = self.qkv(x)
        q, k, v = qkv[..., :C], qkv[..., C:2 * C], qkv[..., 2 * C:]
        def heads(t):
            return t.permute(0, 1, 3, 2).reshape(1, B_ * h, hd, N).permute(0, 1, 3, 2)
        q, k, v = heads(q * self.scale), heads(k), heads(v)
        a = torch.matmul(q, k.transpose(-2, -1)).reshape(1, B_, h, N * N) + self.rpb
        if mask is not None:
            a = a + mask
        a = torch.softmax(a.reshape(1, B_ * h, N, N), dim=-1)
        o = torch.matmul(a, v).permute(0, 1, 3, 2).reshape(1, B_, C, N).permute(0, 1, 3, 2)
        return self.proj(o)
    m.WindowAttention.forward = attn_forward

    def block_forward(self, x, mask_matrix):
        _, L, C = x.shape; H, W = self.H, self.W; ws = self.window_size
        shortcut = x
        x = self.norm1(x).view(1, H, W, C)
        pr = (ws - W % ws) % ws; pb = (ws - H % ws) % ws
        if pr or pb:
            x = F.pad(x, (0, 0, 0, pr, 0, pb))
        Hp, Wp = H + pb, W + pr
        if self.shift_size > 0:
            x = torch.roll(x, shifts=(-self.shift_size, -self.shift_size), dims=(1, 2)); am = mask_matrix
        else:
            am = None
        a = self.attn(wpart(x, ws), mask=am)
        x = wrev(a, ws, Hp, Wp)
        if self.shift_size > 0:
            x = torch.roll(x, shifts=(self.shift_size, self.shift_size), dims=(1, 2))
        if pr or pb:
            x = x[:, :H, :W, :]
        x = shortcut + x.reshape(1, H * W, C)
        return x + self.mlp(self.norm2(x))
    m.SwinTransformerBlock.forward = block_forward

    def merge_forward(self, x, H, W):
        _, L, C = x.shape
        assert H % 2 == 0 and W % 2 == 0
        xr = x.reshape(1, H // 2, 2 * W * C)
        ev = xr[..., :W * C].reshape(1, H // 2, W // 2, 2 * C)
        od = xr[..., W * C:].reshape(1, H // 2, W // 2, 2 * C)
        x = torch.cat([ev[..., :C], od[..., :C], ev[..., C:], od[..., C:]], -1).reshape(1, -1, 4 * C)
        return self.reduction(self.norm(x))
    m.PatchMerging.forward = merge_forward

    def layer_forward(self, x, H, W):
        key = f"mask_{H}_{W}"
        if not hasattr(self, key):
            ws, s = self.window_size, self.shift_size
            Hp = -(-H // ws) * ws; Wp = -(-W // ws) * ws
            img = torch.zeros((1, Hp, Wp, 1)); cnt = 0
            for hs in (slice(0, -ws), slice(-ws, -s), slice(-s, None)):
                for wsl in (slice(0, -ws), slice(-ws, -s), slice(-s, None)):
                    img[:, hs, wsl, :] = cnt; cnt += 1
            mw = m.window_partition(img, ws).view(-1, ws * ws)
            am = mw.unsqueeze(1) - mw.unsqueeze(2)
            am = am.masked_fill(am != 0, -100.0).masked_fill(am == 0, 0.0)
            nW = am.shape[0]
            self.register_buffer(key, am.reshape(1, nW, 1, ws * ws * ws * ws).contiguous())
        am = getattr(self, key)
        for blk in self.blocks:
            blk.H, blk.W = H, W
            x = blk(x, am)
        if self.downsample is not None:
            return x, H, W, self.downsample(x, H, W), (H + 1) // 2, (W + 1) // 2
        return x, H, W, x, H, W
    m.BasicLayer.forward = layer_forward

    def i2p(image, grid_h=2, grid_w=2, patch_ref=None, transformation=None):
        _, c, Hx, Wx = image.shape; h, w = patch_ref.shape[-2], patch_ref.shape[-1]
        hg, wg = Hx // h, Wx // w
        t = image.reshape(1, c * hg * h, wg, w).permute(0, 2, 1, 3)
        t = t.reshape(1, wg, c * hg, h * w).permute(0, 2, 1, 3)
        return t.reshape(1, c * hg * wg, h, w)
    m.image2patches = i2p

    def dcn_forward(self, x):
        if not hasattr(self, "dcn"):
            r = self.regular_conv
            d = torchvision.ops.DeformConv2d(r.in_channels, r.out_channels, r.kernel_size, stride=r.stride,
                                             padding=r.padding, bias=r.bias is not None)
            d.weight.data.copy_(r.weight.data)
            if r.bias is not None: d.bias.data.copy_(r.bias.data)
            self.dcn = d.eval()
        off = self.offset_conv(x)
        mod = 2.0 * torch.sigmoid(self.modulator_conv(x))
        return self.dcn(x, off, mod)
    m.DeformableConv2d.forward = dcn_forward

class Wrap(torch.nn.Module):
    def __init__(s, n): super().__init__(); s.n = n
    def forward(s, x): return s.n(x)[-1].sigmoid()

def prep(path, size):
    from PIL import Image
    im = Image.open(path).convert("RGB")
    x = np.asarray(im.resize((size, size), Image.BILINEAR), np.float32) / 255
    x = (x - [0.485, 0.456, 0.406]) / [0.229, 0.224, 0.225]
    return torch.from_numpy(x.transpose(2, 0, 1)[None].astype(np.float32))

if __name__ == "__main__":
    d, out = sys.argv[1:3]; size = int(sys.argv[3]) if len(sys.argv) > 3 and sys.argv[3].isdigit() else 1024
    check = sys.argv[sys.argv.index("--check") + 1] if "--check" in sys.argv else None
    torch.set_num_threads(4)
    m, net = load(d)
    x = prep(check, size) if check else torch.rand(1, 3, size, size)
    with torch.no_grad():
        ref = Wrap(net)(x) if check else None
        patch(m)
        w = Wrap(net).eval()
        y = w(x)  # cria as constantes (máscaras, viés de posição, DeformConv2d)
        if ref is not None:
            print("diferença para o original: max", float((y - ref).abs().max()), "média", float((y - ref).abs().mean()))
        t = torch.jit.trace(w, x, check_trace=False)
    t.save(out); np.save(out + ".in.npy", x.numpy()); np.save(out + ".out.npy", y.numpy()); print("ok")
