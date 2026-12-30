// Instance coordinates have already been intersected with the window,
// nested clips and the dirty rows. R8 stores masks or four packed color channels.
@group(0) @binding(0) var atlas: texture_2d<f32>;

struct Quad {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) offset: vec2i,
    @location(1) @interpolate(flat) color: vec4f,
}

@vertex
fn quad(@builtin(vertex_index) id: u32,
        @location(0) bounds: vec4f,
        @location(1) offset: vec2i,
        @location(2) color: vec4f) -> Quad {
    let p = select(bounds.xy, bounds.zw, (vec2u(id) & vec2u(1, 2)) != vec2u(0));
    return Quad(vec4f(p, 0., 1.), offset, color);
}

@fragment
fn shade(in: Quad) -> @location(0) vec4f {
    if in.offset.x == 2147483647 {
        return vec4f(in.color.rgb * in.color.a, in.color.a);
    }
    let xy = vec2i(in.position.xy);
    if in.color.a > 0. {
        let mask = textureLoad(atlas, xy + in.offset, 0).r;
        return vec4f(in.color.rgb * in.color.a, in.color.a) * mask;
    }
    let p = xy * 2 + in.offset;
    return vec4f(textureLoad(atlas, p, 0).r,
                 textureLoad(atlas, p + vec2i(1,0), 0).r,
                 textureLoad(atlas, p + vec2i(0,1), 0).r,
                 textureLoad(atlas, p + vec2i(1), 0).r);
}
