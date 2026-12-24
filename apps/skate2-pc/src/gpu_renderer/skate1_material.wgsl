@group(1) @binding(0) var i_diffuse: texture_2d<f32>;
@group(1) @binding(1) var i_lightmap: texture_2d<f32>;
@group(1) @binding(2) var i_normal: texture_2d<f32>;
@group(1) @binding(3) var i_specular: texture_2d<f32>;
@group(1) @binding(4) var i_detail: texture_2d<f32>;
@group(1) @binding(5) var i_decal: texture_2d<f32>;
@group(1) @binding(6) var i_diffuse2: texture_2d<f32>;
@group(1) @binding(7) var i_normal2: texture_2d<f32>;
@group(1) @binding(8) var i_transparent: texture_2d<f32>;
@group(1) @binding(9) var i_environment: texture_cube<f32>;
@group(1) @binding(10) var wrap_sampler: sampler;
@group(1) @binding(11) var clamp_sampler: sampler;
@group(1) @binding(12) var cube_sampler: sampler;

const SUN: vec3<f32> = vec3<f32>(0.79771, 0.443888, 0.408195);
// Skate 2's last pass multiplies the scene by this; the original's has no gain, so what shines by
// itself, which takes no exposure, is divided by it.
const FINAL_GAIN: f32 = 1.41;
const FOG_COLOUR: vec3<f32> = vec3<f32>(0.7133, 0.7666, 0.8974);
const SHADOW_COLOUR: vec3<f32> = vec3<f32>(0.4919, 0.5165, 0.609);
// normal_map_brightness: the light in the normal map's space, the brightest lift, and the
// lightmap's level and gain it fades in with.
const RELIEF_LIGHT: vec3<f32> = vec3<f32>(0.7071, 0.7071, 0.004234);
const RELIEF: vec3<f32> = vec3<f32>(1.41, 1.72, 0.3);
const ALPHA_REFERENCE: f32 = 30.0 / 255.0;

struct PsIn {
    @builtin(position) @invariant position: vec4<f32>,
    @location(0) uv: vec4<f32>,
    @location(1) decal_uv: vec2<f32>,
    @location(2) normal: vec3<f32>,
    @location(3) tangent: vec3<f32>,
    @location(4) binormal: vec3<f32>,
    @location(5) world: vec3<f32>,
    @location(6) @interpolate(flat) lightmap: vec4<f32>,
    @location(7) @interpolate(flat) palette: vec4<f32>,
    @location(8) @interpolate(flat) scales: vec4<f32>,
    @location(9) @interpolate(flat) gloss: vec4<f32>,
    @location(10) @interpolate(flat) tint: vec4<f32>,
}

fn unpack_direction(coded: vec2<f32>) -> vec3<f32> {
    var v = vec3<f32>(coded, 1.0 - abs(coded.x) - abs(coded.y));
    let fold = max(-v.z, 0.0);
    v.x += select(fold, -fold, v.x >= 0.0);
    v.y += select(fold, -fold, v.y >= 0.0);
    return normalize(v);
}

@vertex fn worldVS(
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(7) lightmap: vec4<f32>,
    @location(8) palette: vec4<f32>,
    @location(9) scales: vec4<f32>,
    @location(10) gloss: vec4<f32>,
    @location(11) tint: vec4<f32>,
    @location(12) lightmap_uv: vec4<f32>,
    @location(13) tangent: vec3<f32>,
    @location(14) decal_uv: vec2<f32>
) -> PsIn {
    var output: PsIn;
    var place = position;
    if KIND == KIND_GLARE {
        // A quad authored flat, one metre a side, about its centre, turned to the camera.
        let corner = uv - vec2<f32>(0.5);
        let centre = vec3<f32>(position.x - corner.x, position.y, position.z - corner.y);
        place = centre + globals.camera_axes[0].xyz * corner.x * lightmap_uv.x - globals.camera_axes[1].xyz * corner.y * lightmap_uv.y;
    }
    output.position = world_clip(place);
    if KIND == KIND_GLARE {
        let pulled = world_clip(place + normalize(globals.view_position.xyz - place) * 0.25 * lightmap_uv.x);
        if pulled.w > 0.0 { output.position.z = min(output.position.z, pulled.z / pulled.w * output.position.w); }
    }
    if KIND == KIND_OVERLAY || KIND == KIND_OVERLAY_INCANDESCENT { output.position.z *= 0.9999; }
    if KIND == KIND_FAR { output.position.z += 0.01; }
    output.uv = vec4<f32>(uv, lightmap_uv.xy);
    output.decal_uv = decal_uv;
    // The mesh's tangent with its binormal packed beside the lightmap's coordinates, or its
    // normal alone.
    let direction = unpack_direction(lightmap_uv.zw);
    if dot(tangent, tangent) > 0.01 {
        output.tangent = tangent;
        output.binormal = direction;
        output.normal = cross(tangent, direction);
    } else {
        let aside = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(direction.y) > 0.9);
        output.normal = direction;
        output.tangent = normalize(cross(aside, direction));
        output.binormal = cross(direction, output.tangent);
    }
    output.world = place;
    output.lightmap = lightmap;
    output.palette = palette;
    output.scales = scales;
    output.gloss = gloss;
    output.tint = tint;
    return output;
}

fn fog_amount(world: vec3<f32>) -> f32 {
    let offset = world - globals.view_position.xyz;
    let across = vec2<f32>(dot(offset, globals.camera_axes[0].xyz), dot(offset, globals.camera_axes[2].xyz));
    return min(pow(clamp((length(across) - 70.0) * 0.001, 0.0, 1.0), 0.7), 0.45);
}

// Skate 2's exposure and tone curve over a display colour, whose square is its light.
fn toned(colour: vec3<f32>, gain: f32) -> vec3<f32> {
    let display = max(colour, vec3<f32>(0.0));
    return fog_bloom_tone(vec4<f32>(display * display * gain, 1.0), vec4<f32>(0.0, 0.0, 0.0, 1.0), globals.envattributes2.x).rgb;
}

fn finish(colour: vec3<f32>, world: vec3<f32>, alpha: f32) -> vec4<f32> {
    return vec4<f32>(toned(mix(colour, FOG_COLOUR, fog_amount(world)), 1.0), alpha);
}

// 1 is lit; the shadow fades out from 25 to 35 m.
fn sun_visibility(world: vec3<f32>) -> f32 {
    let near = 1.0 - clamp((length(world - globals.view_position.xyz) - 25.0) / 10.0, 0.0, 1.0);
    return 1.0 - near * (1.0 - csm_shadow_map(vec4<f32>(world, 1.0), vec3<f32>(-0.0005, 10.0, 25.0)));
}

// RenderMan's 32-texel lightmap ramp: base to low over 6, to med at 24, to top at 31.
fn ramp(level: f32) -> vec3<f32> {
    let at = clamp(level * 32.0 - 0.5, 0.0, 31.0);
    let low = vec3<f32>(0.165, 0.22, 0.3);
    let med = vec3<f32>(0.9, 0.875, 0.81);
    let top = vec3<f32>(1.0, 0.974, 0.897);
    if at < 6.0 { return low * (at / 6.0); }
    if at < 24.0 { return mix(low, med, (at - 6.0) / 18.0); }
    return mix(med, top, (at - 24.0) / 7.0);
}

fn lightmap_level(input: PsIn) -> f32 {
    let half_texel = 0.5 / vec2<f32>(textureDimensions(i_lightmap));
    let at = input.uv.zw;
    if KIND == KIND_TREE { return dot(textureSample(i_lightmap, wrap_sampler, at).rgb, input.lightmap.xyz); }
    let taps = textureSample(i_lightmap, wrap_sampler, at + half_texel)
        + textureSample(i_lightmap, wrap_sampler, at + vec2<f32>(-half_texel.x, half_texel.y))
        + textureSample(i_lightmap, wrap_sampler, at - half_texel)
        + textureSample(i_lightmap, wrap_sampler, at + vec2<f32>(half_texel.x, -half_texel.y));
    return dot(taps.rgb, input.lightmap.xyz) * 0.25;
}

fn lit_level(input: PsIn) -> vec3<f32> {
    let level = lightmap_level(input);
    let shaded = min(level, SHADOW_COLOUR.x * 0.5);
    return ramp(mix(shaded, level, sun_visibility(input.world))) * input.lightmap.w;
}

fn unpacked(texel: vec4<f32>) -> vec3<f32> {
    return texel.xyz * 2.0 - vec3<f32>(1.0);
}

fn surface_normal(input: PsIn, vertex_normal: vec3<f32>) -> vec3<f32> {
    let uv = input.uv.xy;
    if NORMAL == NORMAL_MAP { return normalize(unpacked(textureSample(i_normal, wrap_sampler, uv))); }
    if NORMAL == NORMAL_AND_DETAIL {
        let broad = normalize(unpacked(textureSample(i_normal, wrap_sampler, uv)));
        let detail = normalize(unpacked(textureSample(i_detail, wrap_sampler, uv / input.scales.y)));
        return normalize(2.0 * broad + detail);
    }
    if NORMAL == NORMAL_DETAIL { return normalize(unpacked(textureSample(i_detail, wrap_sampler, uv / input.scales.x))); }
    if NORMAL == NORMAL_DETAIL_FINE { return normalize(unpacked(textureSample(i_detail, wrap_sampler, uv / input.scales.y))); }
    if NORMAL == NORMAL_MAP_SCALED { return normalize(unpacked(textureSample(i_normal, wrap_sampler, uv / input.scales.x))); }
    if NORMAL == NORMAL_TERRAIN {
        let first = textureSample(i_normal, wrap_sampler, uv / input.scales.x).xyz;
        let second = textureSample(i_normal2, wrap_sampler, uv / input.scales.y).xyz;
        let flatness = 1.0 - abs(pow(abs(vertex_normal.y), 10.0) + 0.3);
        return normalize(mix(first, second, flatness) * 2.0 - vec3<f32>(1.0));
    }
    if NORMAL == NORMAL_WAVES {
        // Two crossing layers of the wave map, both drifting along the first's u.
        let drift = input.scales.zw * globals.animation_time.x;
        let first = textureSample(i_normal, wrap_sampler, (uv + drift) * 5.0).xyz;
        let second = textureSample(i_normal, wrap_sampler, uv * 4.53).xyz;
        return normalize(mix(first, second, 0.45) * 2.0 - vec3<f32>(1.0));
    }
    return vec3<f32>(0.0, 0.0, 1.0);
}

fn surface_colour(input: PsIn, normal: vec3<f32>) -> vec3<f32> {
    let uv = input.uv.xy;
    var colour = textureSample(i_diffuse, wrap_sampler, uv).rgb;
    if ALBEDO == ALBEDO_PLAIN { colour *= input.palette.rgb; }
    if ALBEDO == ALBEDO_GROUND {
        let over = textureSample(i_diffuse2, wrap_sampler, uv / input.scales.x);
        colour = mix(colour, over.rgb, over.a * input.palette.w) * input.palette.rgb;
    }
    if ALBEDO == ALBEDO_LAYERED {
        let over = textureSample(i_diffuse2, wrap_sampler, uv);
        colour = mix(colour, over.rgb, over.a);
    }
    if ALBEDO == ALBEDO_TERRAIN {
        let first = textureSample(i_diffuse, wrap_sampler, uv / input.scales.x).rgb;
        let second = textureSample(i_diffuse2, wrap_sampler, uv / input.scales.y).rgb;
        colour = mix(first, second, 1.0 - abs(pow(abs(normal.y), 15.0) + 0.1));
    }
    if DECAL {
        let decal = textureSample(i_decal, wrap_sampler, input.decal_uv);
        colour = mix(colour, decal.rgb, decal.a);
    }
    return colour;
}

fn lit(input: PsIn) -> vec3<f32> {
    let vertex_normal = normalize(input.normal);
    let relief = surface_normal(input, vertex_normal);
    var normal = vertex_normal;
    if NORMAL != NORMAL_NONE {
        normal = normalize(relief.x * normalize(input.tangent) + relief.y * normalize(input.binormal) + relief.z * vertex_normal);
    }
    let light = lit_level(input);
    let albedo = surface_colour(input, normal);
    let to_eye = normalize(globals.view_position.xyz - input.world);
    var mask = 0.0;
    if SPECULAR != SPECULAR_NONE || MIRROR != MIRROR_NONE { mask = textureSample(i_specular, wrap_sampler, input.uv.xy).x; }
    var base = light;
    if MIRROR == MIRROR_MAPPED { base = max(light - vec3<f32>(mask * 0.33333), vec3<f32>(0.0)); }
    if NORMAL != NORMAL_NONE { base += dot(RELIEF_LIGHT, relief) * RELIEF.x * clamp(RELIEF.y * (light.r - RELIEF.z), 0.0, 1.0); }
    if MIRROR != MIRROR_NONE {
        let facing = dot(normal, to_eye);
        let mirrored = textureSample(i_environment, cube_sampler, 2.0 * facing * normal - to_eye).rgb;
        base += mirrored * pow(abs(1.0 - abs(facing)), 0.6) * mask;
    }
    var colour = albedo * base;
    if SPECULAR != SPECULAR_NONE {
        let highlight = pow(max(dot(normal, normalize(to_eye + SUN)), 0.0), input.gloss.x) * input.tint.rgb * mask;
        if SPECULAR == SPECULAR_LIGHTMAPPED {
            colour += highlight * light;
        } else {
            colour += highlight * input.gloss.z * clamp(light, vec3<f32>(0.0), vec3<f32>(1.0)) * 0.5;
        }
        if SPECULAR == SPECULAR_SHEEN {
            let broad = mix(normal, vertex_normal, 0.6);
            colour += vec3<f32>(pow(abs(1.0 - clamp(dot(to_eye, broad), 0.0, 1.0)), input.gloss.y) * input.gloss.w * mask);
        }
    }
    return colour;
}

@fragment fn worldPS(input: PsIn) -> @location(0) vec4<f32> {
    let uv = input.uv.xy;
    if KIND == KIND_LIT {
        var alpha = 1.0;
        if ALPHA == ALPHA_TESTED || ALPHA == ALPHA_TRANSPARENT { alpha = textureSample(i_transparent, wrap_sampler, uv).a; }
        if ALPHA == ALPHA_DIFFUSE { alpha = textureSample(i_diffuse, wrap_sampler, uv).a; }
        let colour = lit(input);
        if ALPHA == ALPHA_TESTED && alpha < ALPHA_REFERENCE { discard; }
        return finish(colour, input.world, alpha);
    }
    if KIND == KIND_OVERLAY {
        return finish(lit(input), input.world, textureSample(i_diffuse, wrap_sampler, uv).a);
    }
    if KIND == KIND_TREE {
        let leaf = textureSample(i_diffuse, wrap_sampler, uv) * input.palette;
        let facing = (globals.camera_axes[0].z + globals.camera_axes[1].z) * 0.70710678;
        let colour = leaf.rgb * ramp(lightmap_level(input)) * input.lightmap.w * (facing * input.tint.y + input.tint.x);
        if leaf.a < ALPHA_REFERENCE { discard; }
        return finish(colour, input.world, 1.0);
    }
    if KIND == KIND_FAR {
        // The streamed city covers 500 m about the tile the camera is in.
        let centre = floor(globals.view_position.xz / 200.0) * 200.0 + vec2<f32>(100.0);
        let apart = abs(input.world.xz - centre);
        let colour = textureSample(i_diffuse, wrap_sampler, uv).rgb * ramp(lightmap_level(input)) * input.lightmap.w;
        if max(apart.x, apart.y) < 500.0 { discard; }
        return finish(colour, input.world, 1.0);
    }
    if KIND == KIND_SCROLLING {
        let drifted = uv + input.scales.zw * globals.animation_time.x;
        return vec4<f32>(textureSample(i_diffuse, wrap_sampler, drifted).rgb * input.palette.rgb / FINAL_GAIN, 1.0);
    }
    let texel = textureSample(i_diffuse, wrap_sampler, uv);
    if KIND == KIND_GLARE { return vec4<f32>(texel.rgb / FINAL_GAIN, texel.a); }
    if KIND == KIND_SHADED || KIND == KIND_OVERLAY_INCANDESCENT {
        return finish(texel.rgb * max(vec3<f32>(sun_visibility(input.world)), SHADOW_COLOUR), input.world, select(1.0, texel.a, KIND == KIND_OVERLAY_INCANDESCENT));
    }
    if KIND == KIND_UNTEXTURED {
        return finish(vec3<f32>(0.5) * max(vec3<f32>(sun_visibility(input.world)), SHADOW_COLOUR), input.world, 1.0);
    }
    return finish(texel.rgb, input.world, 1.0);
}

struct SkyIn {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) direction: vec3<f32>,
}

@vertex fn skyVS(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>) -> SkyIn {
    var output: SkyIn;
    output.position = globals.clip_from_camera * vec4<f32>(position, 1.0);
    if globals.animation_time.w > 0.0 { output.position.z = output.position.w; }
    output.uv = uv;
    output.direction = position;
    return output;
}

@fragment fn skyPS(input: SkyIn) -> @location(0) vec4<f32> {
    let glow = pow(max(dot(normalize(SUN), normalize(input.direction)), 0.0), 3.0) * 0.6 + 1.0;
    return vec4<f32>(toned(textureSample(i_diffuse, wrap_sampler, input.uv).rgb, glow), 1.0);
}
