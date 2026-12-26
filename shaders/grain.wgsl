// Film grain: noise from a picture laid over the asset, a new patch of it for every frame
// of film. Dark and bright parts take less grain than the middle, as on film.
// @texture textures/noise.png
// @param amount 0.18 0 1
// @param size 1.5 1 8
// @param rate 24 1 60
// @toggle colored off

fn shade(uv: vec2f) -> vec4f {
    let color = src(uv);
    // The noise repeats across the picture, and starts somewhere else on every frame of film.
    let step = floor(u.time * params.rate);
    let jump = vec2i(fract(vec2f(step * 0.754877, step * 0.569840)) * u.tex_size);
    let place = vec2i(uv * u.resolution / params.size) + jump;
    let noise = tex_px(place % vec2i(u.tex_size)).rgb - 0.5;
    let grain = mix(vec3f(noise.r), noise, params.colored);

    let level = luma(color.rgb);
    let middle = 4.0 * level * (1.0 - level);
    return vec4f(color.rgb + grain * params.amount * mix(0.35, 1.0, middle), color.a);
}
