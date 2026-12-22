struct U {
    screen: vec2<f32>,
    atlas: vec2<f32>,
};
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct I {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) kind: u32,
};

struct O {
    @builtin(position) p: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) kind: u32,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, i: I) -> O {
    let c = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let px = i.pos + c * i.size;
    var o: O;
    o.p = vec4<f32>(px.x / u.screen.x * 2.0 - 1.0, 1.0 - px.y / u.screen.y * 2.0, 0.0, 1.0);
    o.uv = (i.uv + c * i.size) / u.atlas;
    o.color = i.color;
    o.kind = i.kind;
    return o;
}

@fragment
fn fs(o: O) -> @location(0) vec4<f32> {
    let t = textureSampleLevel(tex, samp, o.uv, 0.0);
    if (o.kind == 0u) {
        return o.color;
    }
    if (o.kind == 1u) {
        return vec4<f32>(o.color.rgb, o.color.a * t.a);
    }
    return t;
}
