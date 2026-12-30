// Shared 28-byte instance layout with grid.wgsl. Premultiplied output.
Texture2D<float> atlas : register(t0);

struct Vertex {
    float4 position : SV_Position;
    nointerpolation int2 offset : TEXCOORD;
    nointerpolation float4 color : COLOR;
};

Vertex quad(uint id : SV_VertexID, float4 bounds : POSITION, int2 offset : TEXCOORD, float4 color : COLOR) {
    Vertex v;
    v.position = float4((id & 1) ? bounds.z : bounds.x, (id & 2) ? bounds.w : bounds.y, 0, 1);
    v.offset = offset;
    v.color = color;
    return v;
}

float4 shade(Vertex v) : SV_Target {
    float4 ink = float4(v.color.rgb * v.color.a, v.color.a);
    if (v.offset.x == 2147483647) return ink;
    int2 p = int2(v.position.xy);
    if (v.color.a > 0) return ink * atlas.Load(int3(p + v.offset, 0));
    // The few multicolor tiles pack a premultiplied pixel in a 2x2 block.
    p = p * 2 + v.offset;
    return float4(atlas.Load(int3(p,0)), atlas.Load(int3(p+int2(1,0),0)),
                  atlas.Load(int3(p+int2(0,1),0)), atlas.Load(int3(p+1,0)));
}
