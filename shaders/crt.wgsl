// An old tube television: curved glass, scanlines, an aperture grille, and a slow roll.
// @param curvature 0.12 0 0.5
// @param scanlines 240 60 600
// @param grille 0.25 0 0.6
// @param vignette 0.3 0 1

fn curve(uv: vec2f) -> vec2f {
    let centered = uv * 2.0 - vec2f(1.0);
    let bent = centered * (vec2f(1.0) + params.curvature * centered.yx * centered.yx);
    return bent * 0.5 + vec2f(0.5);
}

fn shade(uv: vec2f) -> vec4f {
    let p = curve(uv);
    if (p.x < 0.0 || p.x > 1.0 || p.y < 0.0 || p.y > 1.0) {
        return vec4f(0.0, 0.0, 0.0, 1.0);
    }

    // A little horizontal bleed between the channels.
    let bleed = 1.5 / u.resolution.x;
    var color = vec3f(src(p + vec2f(bleed, 0.0)).r, src(p).g, src(p - vec2f(bleed, 0.0)).b);

    let scan = 0.5 + 0.5 * sin((p.y * params.scanlines + u.time * 2.0) * 6.28318);
    color *= mix(0.72, 1.0, scan);

    // The grille: each output pixel column favors one channel.
    let column = u32(p.x * u.resolution.x) % 3u;
    var grille = vec3f(1.0 - params.grille * 0.6);
    grille[column] = 1.0 + params.grille * 0.4;
    color *= grille;

    let edge = p * (vec2f(1.0) - p);
    color *= pow(clamp(edge.x * edge.y * 18.0, 0.0, 1.0), params.vignette);
    return vec4f(color * 1.15, 1.0);
}
