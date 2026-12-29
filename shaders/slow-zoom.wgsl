// Moves slowly over the picture for the length of the video, from one view of it to another.
// Made for stills. A view is a zoom, and a place across and down the picture from 0 to 1;
// without zoom there is only one view, the whole picture. The same zoom at both ends pans.
// @param start_zoom 1 1 4
// @param start_x 0.5 0 1
// @param start_y 0.5 0 1
// @param end_zoom 1.3 1 4
// @param end_x 0.5 0 1
// @param end_y 0.5 0 1
// @toggle ease on

fn shade(uv: vec2f) -> vec4f {
    var along = saturate(u.position / max(u.length, 0.001));
    if params.ease > 0.5 {
        along = smoothstep(0.0, 1.0, along);
    }
    // Growing by the same share every second is what looks like a steady zoom.
    let zoom = params.start_zoom * pow(params.end_zoom / params.start_zoom, along);
    let place = mix(
        vec2f(params.start_x, params.start_y),
        vec2f(params.end_x, params.end_y),
        along,
    );
    // The view stays inside the picture, against its edge at a place of 0 or 1.
    return src(uv / zoom + place * (1.0 - 1.0 / zoom));
}
