// Compositor do FiMotion na placa de vídeo. Cada passo é um triângulo que
// cobre a tela; as contas seguem as da CPU (compose.rs e fx.rs) para os dois
// caminhos darem a mesma imagem. Este arquivo é a parte comum; cada passo
// acrescenta as suas texturas e a sua função `fs`.

struct U {
    v: array<vec4<f32>, 16>,
};

@group(0) @binding(0) var<uniform> u: U;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn sstep(a: f32, b: f32, x: f32) -> f32 {
    let t = clamp((x - a) / (b - a), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn luma(c: vec3<f32>) -> f32 {
    return 0.2126 * c.x + 0.7152 * c.y + 0.0722 * c.z;
}
