struct Screen {
    size: vec2f, // points
    ppp: f32,    // pixels per point
    unused: f32,
}
@group(0) @binding(0) var<uniform> screen: Screen;

struct Shape {
    @location(0) rect: vec4f,
    @location(1) params: vec4f, // radius, kind, border width, time
    @location(2) extra: vec4f,  // opacity, padding, kind-specific, kind-specific
    @location(3) a: vec4f,
    @location(4) b: vec4f,
    @location(5) c: vec4f,
}

struct Varying {
    @builtin(position) position: vec4f,
    @location(0) at: vec2f,
    @location(1) @interpolate(flat) rect: vec4f,
    @location(2) @interpolate(flat) params: vec4f,
    @location(3) @interpolate(flat) extra: vec4f,
    @location(4) @interpolate(flat) a: vec4f,
    @location(5) @interpolate(flat) b: vec4f,
    @location(6) @interpolate(flat) c: vec4f,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32, shape: Shape) -> Varying {
    let corner = vec2f(f32(index & 1u), f32(index >> 1u));
    let pad = shape.extra.y;
    let at = mix(shape.rect.xy - pad, shape.rect.zw + pad, corner);
    var out: Varying;
    out.position = vec4f(at.x / screen.size.x * 2.0 - 1.0, 1.0 - at.y / screen.size.y * 2.0, 0.0, 1.0);
    out.at = at;
    out.rect = shape.rect;
    out.params = shape.params;
    out.extra = shape.extra;
    out.a = shape.a;
    out.b = shape.b;
    out.c = shape.c;
    return out;
}

// Signed distance to a rounded box, negative inside.
fn box_distance(at: vec2f, rect: vec4f, radius: f32) -> f32 {
    let half = (rect.zw - rect.xy) * 0.5;
    let r = min(radius, min(half.x, half.y));
    let q = abs(at - (rect.xy + rect.zw) * 0.5) - half + r;
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn cover(distance: f32) -> f32 {
    return clamp(0.5 - distance * screen.ppp, 0.0, 1.0);
}

fn hash(p: vec2f) -> f32 {
    var q = fract(vec3f(p.xyx) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

// Teal to paper, sampled from the reference design.
fn ramp(s: f32) -> vec3f {
    var stops = array<vec4f, 9>(
        vec4f(0.008, 0.176, 0.243, 0.00),
        vec4f(0.020, 0.216, 0.298, 0.12),
        vec4f(0.043, 0.337, 0.427, 0.28),
        vec4f(0.106, 0.404, 0.502, 0.40),
        vec4f(0.200, 0.478, 0.557, 0.52),
        vec4f(0.365, 0.604, 0.655, 0.64),
        vec4f(0.635, 0.745, 0.780, 0.78),
        vec4f(0.855, 0.898, 0.910, 0.91),
        vec4f(0.945, 0.945, 0.945, 1.00),
    );
    var color = stops[0].rgb;
    for (var i = 1; i < 9; i++) {
        let start = stops[i - 1].w;
        color = mix(color, stops[i].rgb, clamp((s - start) / (stops[i].w - start), 0.0, 1.0));
    }
    return color;
}

// Fine grain hides banding; the faint dot lattice is the reference's texture.
fn textured(color: vec3f, pixel: vec2f, depth: f32) -> vec3f {
    let grain = (hash(pixel) - 0.5) * 0.012;
    let cell = abs(fract(pixel / (3.0 * screen.ppp)) - 0.5);
    let lattice = (1.0 - smoothstep(0.18, 0.42, max(cell.x, cell.y))) * 0.014 * (1.0 - depth);
    return color + grain + lattice;
}

fn backdrop(at: vec2f, in: Varying) -> vec3f {
    let time = in.params.w;
    let size = in.rect.zw - in.rect.xy;
    var u = (at.x - in.rect.x) / size.x;
    var v = (at.y - in.rect.y) / in.extra.z;
    u += 0.035 * sin(v * 4.1 + time * 0.9) + 0.02 * sin(time * 0.6 + 1.7);
    v += 0.030 * sin(u * 5.2 - time * 0.7) + 0.015 * sin(u * 11.0 + time * 1.1);
    let down = pow(smoothstep(-0.16, 1.05, v), 1.25);
    let base = clamp(down * 1.08 - 0.05, 0.0, 1.0);
    let light = in.extra.w * smoothstep(0.12, 1.12, u + 0.22 * v);
    let depth = clamp(1.0 - (1.0 - base) * (1.0 - light), 0.0, 1.0);
    let color = textured(ramp(depth), in.position.xy, depth);
    return mix(color, in.a.rgb, smoothstep(0.96, 1.0, depth));
}

fn feature(at: vec2f, in: Varying) -> vec3f {
    let time = in.params.w;
    let size = in.rect.zw - in.rect.xy;
    var p = (at - in.rect.xy) / size;
    p += 0.03 * vec2f(sin(p.y * 5.0 + time * 0.8), sin(p.x * 4.0 - time * 0.6));
    let top = 0.48 * exp(-pow(max(p.y, 0.0) / 0.33, 1.4));
    let top_left = 0.12 * exp(-dot(p, p) / 0.10);
    let br = (p - vec2f(1.06, 1.12)) * vec2f(1.0, 0.85);
    let bl = (p - vec2f(-0.04, 1.12)) * vec2f(0.8, 1.0);
    let depth = 0.11 + top + top_left + 0.76 * exp(-dot(br, br) / 0.13) + 0.34 * exp(-dot(bl, bl) / 0.05);
    return textured(ramp(clamp(depth, 0.0, 0.86)), in.position.xy, depth);
}

@fragment
fn fragment(in: Varying) -> @location(0) vec4f {
    let distance = box_distance(in.at, in.rect, in.params.x);
    let kind = u32(in.params.y + 0.5);
    var color = in.a;
    var mask = cover(distance);
    switch kind {
        case 0u: {
            let v = clamp((in.at.y - in.rect.y) / (in.rect.w - in.rect.y), 0.0, 1.0);
            color = mix(in.a, in.b, v);
            if in.params.z > 0.0 {
                let edge = cover(-(distance + in.params.z)) * in.c.a;
                color = vec4f(mix(color.rgb, in.c.rgb, edge), max(color.a, edge));
            }
        }
        case 1u: {
            color = vec4f(backdrop(in.at, in), 1.0);
        }
        case 2u: {
            let blur = in.extra.z;
            let t = clamp(0.5 - distance / (2.0 * blur), 0.0, 1.0);
            mask = t * t * (3.0 - 2.0 * t);
        }
        case 3u: {
            color = vec4f(feature(in.at, in), 1.0);
        }
        case 4u: {
            let along = (in.at.x + in.at.y) * 0.70710678;
            let period = 3.4;
            let line = abs(fract(along / period) - 0.5) * period;
            color = mix(in.a, in.b, clamp(0.5 - (line - 0.62) * screen.ppp, 0.0, 1.0));
        }
        default: {
            let center = (in.rect.xy + in.rect.zw) * 0.5;
            let t = clamp(1.0 - length(in.at - center) / in.params.x, 0.0, 1.0);
            mask = t * t * (3.0 - 2.0 * t);
        }
    }
    let alpha = color.a * mask * in.extra.x;
    return vec4f(color.rgb * alpha, alpha);
}
