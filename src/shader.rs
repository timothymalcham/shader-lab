//! Turns a shader file from `shaders/` into a validated naga module.

pub const PRELUDE: &str = include_str!("prelude.wgsl");

/// What the preview shows when asked to bypass the selected shader.
pub const PASSTHROUGH: &str = "fn shade(uv: vec2f) -> vec4f { return src(uv); }";

/// What puts the finished picture on screen: it reads the smaller copies of the picture when
/// the picture is shown smaller than it is, which keeps fine detail from shimmering. It draws
/// the part of the picture that is in view, which starts at `u.mouse` and is `u.tex_size` of
/// the whole: this shader has no pointer and no second picture to need those for. Its second
/// picture is the asset as it is, shown left of a line `u.time` of the way across the
/// picture, and nowhere when that is below zero. It is opaque whatever the shaders return.
pub const SHOW: &str = "fn shade(uv: vec2f) -> vec4f {
    let at = u.mouse + uv * u.tex_size;
    let shaded = textureSample(src_tex, src_smp, at);
    let original = textureSample(tex_tex, src_smp, at);
    // How far right of the line this is, in pixels of the screen.
    let right = (at.x - u.time) * u.resolution.x;
    if u.time < 0.0 {
        return vec4f(shaded.rgb, 1.0);
    }
    if abs(right) < 0.75 {
        return vec4f(1.0);
    }
    return select(shaded, original, right < 0.0);
}";

/// A video's place in time, drawn under it in the preview: a line with a mark at the frame on
/// screen and the part that is kept. Places along the line are from 0 to 1.
pub const TIMELINE: &str = "\
// @param playhead 0 0 1
// @param start 0 0 1
// @param end 1 0 1
// @param trimmed 0 0 1
// @param inset 12 0 1000
// @param scale 1 0 16
// @color ground #000000

fn shade(uv: vec2f) -> vec4f {
    let p = uv * u.resolution;
    // Sizes are in the points of the window, which are this many pixels each.
    let point = params.scale;
    let length = u.resolution.x - 2.0 * params.inset;
    let along = (p.x - params.inset) / length;
    let off_middle = abs(p.y - u.resolution.y / 2.0) / point;
    // The marks are light on a dark ground and dark on a light one.
    let mark = select(vec3f(0.92), vec3f(0.12), luma(params.ground) > 0.5);
    let faint = mix(params.ground, mark, 0.16);
    let kept = mix(params.ground, mark, 0.55);

    var color = params.ground;
    if p.y < point {
        color = faint;
    }
    if along >= 0.0 && along <= 1.0 && off_middle < 1.0 {
        color = faint;
        if params.trimmed > 0.5 && along >= params.start && along <= params.end {
            color = kept;
        }
    }
    let from_ends = min(abs(along - params.start), abs(along - params.end)) * length / point;
    if from_ends < 1.5 && off_middle < 5.0 {
        color = kept;
    }
    if abs(along - params.playhead) * length / point < 1.0 && off_middle < 8.0 {
        color = mark;
    }
    return vec4f(color, 1.0);
}
";

pub const TEMPLATE: &str = "\
// The asset at this pixel, unchanged. See shaders/README.md for what's available.
fn shade(uv: vec2f) -> vec4f {
    return src(uv);
}
";

/// How many parameters a shader can declare.
pub const MAX_PARAMS: usize = 16;

/// The size in bytes of the uniform that holds the parameters: room for the most there can be
/// of the largest kind.
pub const PARAMS_SIZE: usize = MAX_PARAMS * 16;

/// A value a shader declares in a comment, which the app shows as a control and the shader
/// reads as `params.name`.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: String,
    pub kind: ParamKind,
    /// Byte range of the value in the shader file, which is where a new value is written.
    pub value_range: std::ops::Range<usize>,
    /// Whether a number has one value for the whole video, and cannot move over it: one that
    /// says when something happens is needed before it does.
    pub fixed: bool,
}

/// What a number is at a place between the start of the video and its end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// From 0 at the start to 1 at the end.
    pub at: f32,
    pub value: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParamKind {
    /// `// @param name default min max`: an `f32` set with a slider. Also what `// @offset`
    /// and `// @speed` declare, which are for the app and not in `params`.
    Number {
        value: f32,
        /// What it has become by the end of the video, for a number that moves. It is
        /// written behind the value, as in `0.2->1.5`.
        to: Option<f32>,
        /// What it is on the way there, in order, as in `0->0.8@42.5%->0`. There are none for a
        /// number that does not move.
        between: Vec<Point>,
        min: f32,
        max: f32,
    },
    /// `// @color name #rrggbb`: a `vec3f` set with a color picker.
    Color([u8; 3]),
    /// `// @toggle name on`: an `f32` that is 1 when on and 0 when off, set with a switch.
    Toggle(bool),
    /// `// @fit fill`: how a second picture of another shape than the asset's is laid over
    /// it. It is for the app and not in `params`.
    Fit(Fit),
}

/// How a second picture is laid over a frame of another shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    /// It covers the frame, and what sticks out is cut off.
    Fill,
    /// All of it is in the frame, between bars.
    Fit,
    /// It is pulled into the frame's shape.
    Stretch,
}

impl Fit {
    pub const ALL: [Self; 3] = [Self::Fill, Self::Fit, Self::Stretch];

    pub fn text(self) -> &'static str {
        match self {
            Self::Fill => "fill",
            Self::Fit => "fit",
            Self::Stretch => "stretch",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|fit| fit.text() == text)
    }

    /// How much of a picture is spread over a frame, across and down: 1 is all of it.
    pub fn spread(self, frame: [f32; 2], picture: [f32; 2]) -> [f32; 2] {
        // Above 1, the picture is the wider of the two.
        let wider = (picture[0] * frame[1]) / (picture[1] * frame[0]);
        match self {
            Self::Stretch => [1.0, 1.0],
            Self::Fill => [(1.0 / wider).min(1.0), wider.min(1.0)],
            Self::Fit => [(1.0 / wider).max(1.0), wider.max(1.0)],
        }
    }
}

impl ParamKind {
    /// The distance between two positions of a number's slider: a round number near a
    /// hundredth of its range.
    pub fn step(min: f32, max: f32) -> f32 {
        let range = max - min;
        if range <= 0.0 {
            return 1.0;
        }
        10f32.powf((range / 100.0).log10().floor())
    }

    /// The value as it is written to the file.
    pub fn text(&self) -> String {
        match self {
            Self::Color([r, g, b]) => format!("#{r:02x}{g:02x}{b:02x}"),
            Self::Toggle(true) => "on".to_string(),
            Self::Toggle(false) => "off".to_string(),
            Self::Fit(fit) => fit.text().to_string(),
            Self::Number {
                value,
                to,
                between,
                min,
                max,
            } => {
                let text = |value| number_text(value, *min, *max);
                let Some(to) = to else {
                    return text(*value);
                };
                let between = between
                    .iter()
                    .map(|point| format!("{}@{}->", text(point.value), percent(point.at)))
                    .collect::<String>();
                format!("{}->{between}{}", text(*value), text(*to))
            }
        }
    }

    /// The value as it is shown beside its slider: what a number is on the way has sliders of
    /// its own.
    pub fn short_text(&self) -> String {
        let mut kind = self.clone();
        if let Self::Number { between, .. } = &mut kind {
            between.clear();
        }
        kind.text()
    }

    /// This kind of parameter holding the value that `text` spells, if it spells one.
    pub fn with_text(&self, text: &str) -> Option<Self> {
        match *self {
            Self::Number { min, max, .. } => Some(Course::parse(text)?.within(min, max)),
            Self::Color(_) => parse_hex(text).map(Self::Color),
            Self::Toggle(_) => match text {
                "on" => Some(Self::Toggle(true)),
                "off" => Some(Self::Toggle(false)),
                _ => None,
            },
            Self::Fit(_) => Fit::parse(text).map(Self::Fit),
        }
    }

    /// Whether the value is not the same all through the video.
    pub fn moves(&self) -> bool {
        match self {
            Self::Number {
                value,
                to: Some(to),
                between,
                ..
            } => to != value || between.iter().any(|point| point.value != *value),
            _ => false,
        }
    }

    /// What a number is at a place in the video, from 0 at its start to 1 at its end.
    pub fn number_at(&self, along: f32) -> Option<f32> {
        match self {
            Self::Number {
                value, to, between, ..
            } => Some(value_at(*value, between, *to, along)),
            _ => None,
        }
    }

    fn wgsl_type(&self) -> &'static str {
        match self {
            Self::Number { .. } | Self::Toggle(_) | Self::Fit(_) => "f32",
            Self::Color(_) => "vec3f",
        }
    }

    /// The alignment and size in bytes that WGSL gives the kind's type in a uniform.
    fn layout(&self) -> (usize, usize) {
        match self {
            Self::Number { .. } | Self::Toggle(_) | Self::Fit(_) => (4, 4),
            Self::Color(_) => (16, 12),
        }
    }
}

/// A number with as many digits as the step of its slider calls for.
pub fn number_text(value: f32, min: f32, max: f32) -> String {
    let decimals = (-ParamKind::step(min, max).log10().floor()).clamp(0.0, 6.0) as usize;
    trimmed(format!("{value:.decimals$}"))
}

/// A place in the video as it is written: exact enough for a frame of a long one.
pub fn percent(at: f32) -> String {
    trimmed(format!("{:.3}", at * 100.0)) + "%"
}

/// A number without zeros at its end that say nothing, and without "-0".
fn trimmed(text: String) -> String {
    let text = match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.'),
        false => text.as_str(),
    };
    text.strip_prefix('-')
        .filter(|digits| digits.parse() == Ok(0.0f32))
        .unwrap_or(text)
        .to_string()
}

/// What a number is at a place in the video. It goes evenly from each point to the next, and
/// at once where two are at the same place.
fn value_at(value: f32, between: &[Point], to: Option<f32>, along: f32) -> f32 {
    let Some(to) = to else {
        return value;
    };
    let mut before = Point { at: 0.0, value };
    let end = Point { at: 1.0, value: to };
    for next in between.iter().chain([&end]) {
        if along < next.at {
            let part = (along - before.at) / (next.at - before.at);
            return before.value + (next.value - before.value) * part.max(0.0);
        }
        before = *next;
    }
    to
}

/// How far apart two places in a video are that are written the same.
const SAME_PLACE: f64 = 1e-5;

/// What is written for a number: its value, or all it goes through when it moves.
struct Course {
    value: f32,
    between: Vec<Point>,
    to: Option<f32>,
}

impl Course {
    fn parse(text: &str) -> Option<Self> {
        let number = |text: &str| {
            let value = text.trim().parse::<f32>().ok();
            value.filter(|value| value.is_finite())
        };
        let mut parts = text.split("->").collect::<Vec<_>>().into_iter();
        let value = number(parts.next()?)?;
        let to = match parts.next_back() {
            Some(to) => Some(number(to)?),
            None => None,
        };
        let between = parts
            .map(|part| {
                let (value, at) = part.split_once('@')?;
                let at = number(at.trim().strip_suffix('%')?)? / 100.0;
                let value = number(value)?;
                (0.0..=1.0).contains(&at).then_some(Point { at, value })
            })
            .collect::<Option<Vec<_>>>()?;
        between
            .is_sorted_by(|one, next| one.at <= next.at)
            .then_some(Self { value, between, to })
    }

    /// The number with a slider from `min` to `max`, which all of it is kept in.
    fn within(self, min: f32, max: f32) -> ParamKind {
        ParamKind::Number {
            value: self.value.clamp(min, max),
            to: self.to.map(|to| to.clamp(min, max)),
            between: self
                .between
                .into_iter()
                .map(|point| Point {
                    value: point.value.clamp(min, max),
                    ..point
                })
                .collect(),
            min,
            max,
        }
    }

    fn text(&self) -> String {
        let text = |value: f32| trimmed(format!("{value:.6}"));
        let Some(to) = self.to else {
            return text(self.value);
        };
        let between = self
            .between
            .iter()
            .map(|point| format!("{}@{}->", text(point.value), percent(point.at)))
            .collect::<String>();
        format!("{}->{between}{}", text(self.value), text(to))
    }

    /// Has the points be where they were in the picture when only `part` of the video is left,
    /// or when more is there. Those outside it are gone.
    fn keep(&mut self, part: &std::ops::Range<f64>) {
        let length = (part.end - part.start).max(f64::EPSILON);
        for point in &mut self.between {
            point.at = ((f64::from(point.at) - part.start) / length) as f32;
        }
        // One at an end would be in the way of the slider for that end.
        let inside = SAME_PLACE / length..1.0 - SAME_PLACE / length;
        self.between
            .retain(|point| inside.contains(&f64::from(point.at)));
    }
}

/// What is written for a number that moves over a video when only `part` of it is left, given
/// from 0 at its start to 1 at its end, or when more is there. The points stay where they are
/// in the picture, and the number goes from what it was at the start to what it was at the end.
/// `None` for anything else, and when nothing is different.
pub fn trim_points(text: &str, part: std::ops::Range<f64>) -> Option<String> {
    let mut course = Course::parse(text)?;
    if course.between.is_empty() {
        return None;
    }
    course.keep(&part);
    Some(course.text()).filter(|new| new != text)
}

/// What is written for a number that moves over a video for `part` of it to look as it did.
/// `None` for anything else.
pub fn cut_out(text: &str, part: std::ops::Range<f64>) -> Option<String> {
    let mut course = Course::parse(text)?;
    course.to?;
    let at = |along: f64| value_at(course.value, &course.between, course.to, along as f32);
    // A point right at the cut says what the number is there, to the digit.
    let is_at = |along: f64| move |point: &&Point| (f64::from(point.at) - along).abs() < SAME_PLACE;
    let points = &course.between;
    let start = points.iter().rev().find(is_at(part.start));
    let end = points.iter().find(is_at(part.end));
    let start = start.map_or_else(|| at(part.start), |point| point.value);
    let end = end.map_or_else(|| at(part.end), |point| point.value);
    course.keep(&part);
    (course.value, course.to) = (start, Some(end));
    Some(course.text())
}

/// How many seconds after the asset, or after the shader's change, a second video starts.
pub const OFFSET: &str = "@offset";
/// How fast a second video plays.
pub const SPEED: &str = "@speed";
/// How a second picture of another shape is laid over the asset.
pub const FIT: &str = "@fit";

impl Param {
    /// Whether this sets how a second picture is shown, which is the app's to do: it is not
    /// in the shader's `params`. Such a parameter goes by its tag, which no other can be
    /// named.
    pub fn is_for_second(&self) -> bool {
        self.name.starts_with('@')
    }
}

/// How a second picture is laid over the asset, which without a line for it is stretched.
pub fn fit(params: &[Param]) -> Fit {
    params
        .iter()
        .find_map(|param| match param.kind {
            ParamKind::Fit(fit) => Some(fit),
            _ => None,
        })
        .unwrap_or(Fit::Stretch)
}

/// The value of the number of a name, at the start of the video.
pub fn number(params: &[Param], name: &str) -> Option<f32> {
    params.iter().find_map(|param| match param.kind {
        ParamKind::Number { value, .. } if param.name == name => Some(value),
        _ => None,
    })
}

/// The parameters that are in the uniform, each with its byte offset by WGSL's layout rules.
fn packed(params: &[Param]) -> Vec<(&Param, usize)> {
    let mut end = 0usize;
    params
        .iter()
        .filter(|param| !param.is_for_second())
        .map(|param| {
            let (alignment, size) = param.kind.layout();
            let offset = end.next_multiple_of(alignment);
            end = offset + size;
            (param, offset)
        })
        .collect()
}

/// The contents of the uniform that holds `params` at a place in the video, which goes from 0
/// at its start to 1 at its end.
pub fn pack_params(params: &[Param], along: f32) -> [u8; PARAMS_SIZE] {
    let mut bytes = [0; PARAMS_SIZE];
    for (param, offset) in packed(params) {
        let values = match param.kind {
            ParamKind::Number { .. } => Vec::from_iter(param.kind.number_at(along)),
            ParamKind::Toggle(on) => vec![f32::from(u8::from(on))],
            // Colors are gamma-encoded, like the asset's.
            ParamKind::Color(color) => color.map(|channel| f32::from(channel) / 255.0).to_vec(),
            ParamKind::Fit(_) => Vec::new(),
        };
        for (index, value) in values.into_iter().enumerate() {
            let start = offset + index * 4;
            bytes[start..start + 4].copy_from_slice(&value.to_ne_bytes());
        }
    }
    bytes
}

/// Gives the parameters the values that are named for them and that suit their kind.
pub fn set_values(params: &mut [Param], values: &[(String, String)]) {
    for param in params {
        if let Some(kind) = values
            .iter()
            .find(|(name, _)| *name == param.name)
            .and_then(|(_, text)| param.kind.with_text(text))
        {
            param.kind = kind;
            if let ParamKind::Number { to, between, .. } = &mut param.kind
                && param.fixed
            {
                *to = None;
                between.clear();
            }
        }
    }
}

/// What the second picture goes by among a pass's own values. No parameter can have the name.
pub const TEXTURE: &str = "@texture";

/// The second picture of a pass with values of its own: the one they name, or else the
/// shader's. `None` for a shader that reads no second picture.
pub fn chosen_texture(source: &str, values: &[(String, String)]) -> Option<String> {
    let declared = parse_texture(source).ok()??;
    let own = values.iter().find(|(name, _)| name == TEXTURE);
    Some(own.map_or(declared.name, |(_, name)| name.clone()))
}

/// Everything there is to set about a pass, as a look holds it.
pub fn values_of(params: &[Param], texture: Option<String>) -> Vec<(String, String)> {
    texture
        .map(|name| (TEXTURE.to_string(), name))
        .into_iter()
        .chain(
            params
                .iter()
                .map(|param| (param.name.clone(), param.kind.text())),
        )
        .collect()
}

pub struct Compiled {
    pub module: naga::Module,
    pub params: Vec<Param>,
    /// Whether the output changes from frame to frame without the asset changing.
    pub animated: bool,
    /// Whether the shader reads what it drew in the frame before, with `prev`.
    pub feedback: bool,
    /// Whether the shader reads what it is given blurred, with `src_blur`.
    pub blurs: bool,
    /// Whether the shader reads where the pointer is, so has to be drawn again when it moves.
    pub pointed: bool,
    /// Whether the shader reads how loud the asset's sound is.
    pub listens: bool,
    /// Whether the shader reads where in the video the frame it draws is.
    pub positioned: bool,
    /// The parameters that say when the shader's change starts and how long it takes.
    pub change: Option<Change>,
    /// The second picture the shader reads, with `tex`.
    pub texture: Option<TextureName>,
}

/// A shader's `// @change` line: the shader goes over from one thing to another once in the
/// asset, when these two of its parameters say.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// The number from 0, for a change that starts with the asset, to 1, for one that is over
    /// when the asset is.
    pub moment: String,
    /// The number of seconds it takes.
    pub seconds: String,
}

impl Change {
    /// How many seconds into an asset of a length the change starts, and how long it takes.
    pub fn times(&self, params: &[Param], length: f64) -> (f64, f64) {
        let value = |name| f64::from(number(params, name).unwrap_or_default());
        let seconds = value(&self.seconds).max(0.0);
        (value(&self.moment) * (length - seconds).max(0.0), seconds)
    }
}

/// A shader's `// @texture` line: a picture in `assets/` for the shader to read beside the
/// asset it is drawn over.
#[derive(Clone, Debug, PartialEq)]
pub struct TextureName {
    /// The picture's path in `assets/`.
    pub name: String,
    /// Byte range of that path in the shader file, which is where another is written.
    pub name_range: std::ops::Range<usize>,
    /// 1-based line of the declaration in the shader file.
    pub line: u32,
    /// Byte range of the declaration in the shader file.
    pub range: std::ops::Range<usize>,
}

#[derive(Clone, Debug)]
pub struct CompileError {
    pub message: String,
    /// 1-based line in the shader file, when the error is in the file.
    pub line: Option<u32>,
    /// Byte range of the error in the shader file.
    pub range: Option<std::ops::Range<usize>>,
}

pub fn compile(source: &str) -> Result<Compiled, CompileError> {
    let params = parse_params(source)?;
    let texture = parse_texture(source)?;
    let change = parse_change(source, &params)?;
    // The prelude goes after the file so that line numbers in errors are the file's own.
    let full = format!("{source}\n{PRELUDE}\n{}", params_declaration(&params));
    let error = |message: String, location: Option<naga::SourceLocation>| {
        let location = location.filter(|location| (location.offset as usize) < source.len());
        CompileError {
            message: describe(message, source, location.is_some()),
            line: location.map(|location| location.line_number),
            range: location.map(|location| {
                let start = location.offset as usize;
                start..(start + location.length as usize).min(source.len())
            }),
        }
    };

    let module = naga::front::wgsl::parse_str(&full).map_err(|e| {
        error(
            e.emit_to_string_with_path(&full, "shader"),
            e.location(&full),
        )
    })?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&module)
    .map_err(|e| {
        error(
            e.emit_to_string_with_path(&full, "shader"),
            e.location(&full),
        )
    })?;

    Ok(Compiled {
        module,
        params,
        // A shader that builds on its own output changes with every frame it draws.
        animated: uses_time(source) || calls(source, "prev"),
        feedback: calls(source, "prev"),
        blurs: calls(source, "src_blur"),
        pointed: code_lines(source).any(|line| line.contains("u.mouse")),
        listens: code_lines(source).any(|line| line.contains("u.level")),
        positioned: code_lines(source).any(|line| {
            ["u.position", "u.length", "u.change"]
                .iter()
                .any(|name| line.contains(name))
        }),
        change,
        texture,
    })
}

/// Reads the `// @texture` line of a shader, if it has one.
pub fn parse_texture(source: &str) -> Result<Option<TextureName>, CompileError> {
    let mut texture = None;
    let mut offset = 0;
    for (index, line) in source.split_inclusive('\n').enumerate() {
        let line_start = offset;
        offset += line.len();
        let Some(name) = line
            .trim_start()
            .strip_prefix("//")
            .and_then(|comment| comment.trim_start().strip_prefix("@texture"))
        else {
            continue;
        };
        let (line, range) = (
            index as u32 + 1,
            line_start..line_start + line.trim_end().len(),
        );
        let error = |message: &str| CompileError {
            message: format!(
                "error: {message}\n\nA texture is declared as:\n\n    \
                 // @texture textures/noise.png\n\nwith the path of a picture or a video in assets/."
            ),
            line: Some(line),
            range: Some(range.clone()),
        };
        let name = name.trim();
        if name.is_empty() {
            return Err(error("the texture line names no picture"));
        }
        if texture.is_some() {
            return Err(error("a shader reads one texture, and this is a second"));
        }
        // `name` is a slice of `source`, so its address gives its position.
        let name_start = name.as_ptr() as usize - source.as_ptr() as usize;
        texture = Some(TextureName {
            name: name.to_string(),
            name_range: name_start..name_start + name.len(),
            line,
            range: range.clone(),
        });
    }
    Ok(texture)
}

/// Reads the `// @change` line of a shader, if it has one.
fn parse_change(source: &str, params: &[Param]) -> Result<Option<Change>, CompileError> {
    let mut change = None;
    let mut offset = 0;
    for (index, line) in source.split_inclusive('\n').enumerate() {
        let line_start = offset;
        offset += line.len();
        let Some(names) = line
            .trim_start()
            .strip_prefix("//")
            .and_then(|comment| comment.trim_start().strip_prefix("@change"))
        else {
            continue;
        };
        let error = |message: &str| CompileError {
            message: format!(
                "error: {message}\n\nA change is declared as:\n\n    // @change moment seconds\n\n\
                 with the names of two numbers that the shader declares with // @param."
            ),
            line: Some(index as u32 + 1),
            range: Some(line_start..line_start + line.trim_end().len()),
        };
        let &[moment, seconds] = &names.split_whitespace().collect::<Vec<_>>()[..] else {
            return Err(error("a change needs the names of two parameters"));
        };
        if [moment, seconds]
            .iter()
            .any(|name| number(params, name).is_none())
        {
            return Err(error("a change goes by numbers the shader declares"));
        }
        if change.is_some() {
            return Err(error("a shader makes one change, and this is a second"));
        }
        change = Some(Change {
            moment: moment.to_string(),
            seconds: seconds.to_string(),
        });
    }
    Ok(change)
}

/// How many seconds a shader takes to go from one picture to another. `None` for one that
/// does not do that, and cannot be a transition.
pub fn transition_seconds(source: &str) -> Option<f64> {
    parse_texture(source).ok()??;
    let params = parse_params(source).ok()?;
    let change = parse_change(source, &params).ok()??;
    number(&params, &change.seconds).map(f64::from)
}

/// What there is to set about a shader as a transition: all but when it happens and how long
/// it takes, which its place between two clips says, and how its second picture is shown.
pub fn transition_params(source: &str) -> Vec<Param> {
    let mut params = parse_params(source).unwrap_or_default();
    let change = parse_change(source, &params).ok().flatten();
    params.retain(|param| {
        let timing = change
            .as_ref()
            .is_some_and(|change| [&change.moment, &change.seconds].contains(&&param.name));
        !timing && !param.is_for_second()
    });
    params
}

/// Reads the `// @param`, `// @color` and `// @toggle` lines of a shader, and its `// @fit`,
/// `// @offset` and `// @speed` lines.
pub fn parse_params(source: &str) -> Result<Vec<Param>, CompileError> {
    let mut params: Vec<Param> = Vec::new();
    // The names on the `// @change` line, which may come after the parameters it names.
    let changes = source
        .lines()
        .filter_map(|line| {
            let comment = line.trim_start().strip_prefix("//")?;
            comment.trim_start().strip_prefix("@change")
        })
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>();
    let mut offset = 0;
    for (index, line) in source.split_inclusive('\n').enumerate() {
        let line_start = offset;
        offset += line.len();
        let Some(comment) = line.trim_start().strip_prefix("//").map(str::trim_start) else {
            continue;
        };
        let Some((tag, declaration)) = ["@param", "@color", "@toggle", OFFSET, SPEED, FIT]
            .into_iter()
            .find_map(|tag| Some((tag, comment.strip_prefix(tag)?)))
        else {
            continue;
        };
        let error = |message: &str| CompileError {
            message: format!(
                "error: {message}\n\n    {}\n\nParameters are declared as:\n\n    \
                 // @param name default min max\n    // @color name #rrggbb\n    \
                 // @toggle name on\n    // @offset default min max\n    \
                 // @speed default min max\n    // @fit fill",
                line.trim()
            ),
            line: Some(index as u32 + 1),
            range: Some(line_start..line_start + line.trim_end().len()),
        };

        let tokens = declaration.split_whitespace().collect::<Vec<_>>();
        // What sets how a second picture is shown goes by its tag.
        let for_second = [OFFSET, SPEED, FIT].contains(&tag);
        let tokens = match for_second {
            true => [&[tag], tokens.as_slice()].concat(),
            false => tokens,
        };
        let (name, value, kind) = match (tag, tokens.as_slice()) {
            ("@param" | OFFSET | SPEED, &[name, value, min, max]) => {
                let (Some(course), Ok(min), Ok(max)) =
                    (Course::parse(value), min.parse::<f32>(), max.parse::<f32>())
                else {
                    return Err(error(
                        "the default, minimum and maximum must be numbers, and a default that \
                         moves is like 0->1 or 0->0.8@42.5%->0",
                    ));
                };
                if !(min < max) {
                    return Err(error("the minimum must be less than the maximum"));
                }
                let fixed = for_second || changes.contains(&name);
                if fixed && course.to.is_some() {
                    return Err(error("what says when something happens cannot move"));
                }
                (name, value, course.within(min, max))
            }
            ("@toggle", &[name, value]) => match value {
                "on" => (name, value, ParamKind::Toggle(true)),
                "off" => (name, value, ParamKind::Toggle(false)),
                _ => return Err(error("a toggle is either on or off")),
            },
            (FIT, &[name, value]) => match Fit::parse(value) {
                Some(fit) => (name, value, ParamKind::Fit(fit)),
                None => return Err(error("a picture is laid over by fill, fit or stretch")),
            },
            ("@color", &[name, value]) => {
                let Some(color) = parse_hex(value) else {
                    return Err(error("a color is written as #rrggbb"));
                };
                (name, value, ParamKind::Color(color))
            }
            ("@param", _) => return Err(error("a parameter needs a name and three numbers")),
            (OFFSET | SPEED, _) => return Err(error("this needs three numbers")),
            (FIT, _) => return Err(error("this needs one word")),
            ("@color", _) => return Err(error("a color needs a name and a value")),
            _ => return Err(error("a toggle needs a name and on or off")),
        };

        let is_identifier = name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !is_identifier && !for_second {
            return Err(error("a parameter's name must be an identifier"));
        }
        if params.iter().any(|param| param.name == name) {
            return Err(error("this parameter is declared twice"));
        }
        if params.len() == MAX_PARAMS {
            return Err(error("a shader can declare at most 16 parameters"));
        }
        // `value` is a slice of `source`, so its address gives its position.
        let value_start = value.as_ptr() as usize - source.as_ptr() as usize;
        params.push(Param {
            name: name.to_string(),
            kind,
            value_range: value_start..value_start + value.len(),
            fixed: for_second || changes.contains(&name),
        });
    }
    Ok(params)
}

fn parse_hex(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != 6 || !digits.is_ascii() {
        return None;
    }
    let channel = |index: usize| u8::from_str_radix(&digits[index * 2..index * 2 + 2], 16).ok();
    Some([channel(0)?, channel(1)?, channel(2)?])
}

/// The uniform that holds the parameters.
fn params_declaration(params: &[Param]) -> String {
    let mut declaration = String::from("struct SlParams {\n");
    let packed = packed(params);
    for (param, _) in &packed {
        declaration.push_str(&format!(
            "    {}: {},\n",
            param.name,
            param.kind.wgsl_type()
        ));
    }
    if packed.is_empty() {
        // A struct needs a member.
        declaration.push_str("    sl_unused: f32,\n");
    }
    declaration.push_str("}\n@group(0) @binding(3) var<uniform> params: SlParams;\n");
    declaration
}

fn describe(message: String, source: &str, in_file: bool) -> String {
    let message = message.trim_end().to_string();
    if !in_file && !defines_shade(source) {
        return format!(
            "Every shader needs an entry point:\n\n    fn shade(uv: vec2f) -> vec4f\n\n{message}"
        );
    }
    message
}

fn defines_shade(source: &str) -> bool {
    code_lines(source).any(|line| {
        line.split("fn ")
            .nth(1)
            .is_some_and(|rest| rest.trim_start().starts_with("shade"))
    })
}

fn uses_time(source: &str) -> bool {
    code_lines(source).any(|line| {
        ["u.time", "u.delta", "u.frame"]
            .iter()
            .any(|name| line.contains(name))
    })
}

/// Whether the code calls the function of a name.
fn calls(source: &str, function: &str) -> bool {
    let call = format!("{function}(");
    code_lines(source).any(|line| {
        line.match_indices(&call).any(|(at, _)| {
            // Not the end of a longer name, such as `my_prev(`.
            !line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
        })
    })
}

/// The file's lines without `//` comments.
fn code_lines(source: &str) -> impl Iterator<Item = &str> {
    source
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_and_passthrough_compile() {
        assert!(compile(TEMPLATE).is_ok());
        assert!(!compile(PASSTHROUGH).unwrap().animated);
    }

    #[test]
    fn errors_point_at_the_file_line() {
        let error = compile("fn shade(uv: vec2f) -> vec4f {\n    return nope(uv);\n}\n")
            .err()
            .unwrap();
        assert_eq!(error.line, Some(2));
    }

    #[test]
    fn missing_entry_point_is_explained() {
        let error = compile("fn other() {}\n").err().unwrap();
        assert_eq!(error.line, None);
        assert!(error.message.contains("fn shade(uv: vec2f) -> vec4f"));
    }

    #[test]
    fn params_are_read_and_usable() {
        let source = "// @param amount 0.25 0 1\n// @color tint #ff8000\n// @toggle flip off\n\
                      fn shade(uv: vec2f) -> vec4f {\n\
                          let at = mix(uv, vec2f(1.0) - uv, params.flip);\n\
                          return vec4f(src(at).rgb * params.tint * params.amount, 1.0);\n\
                      }";
        let params = compile(source).unwrap().params;
        assert_eq!(params.len(), 3);
        assert_eq!(params[2].kind, ParamKind::Toggle(false));
        assert_eq!(&source[params[2].value_range.clone()], "off");
        assert_eq!(ParamKind::Toggle(true).text(), "on");
        assert_eq!(
            params[0].kind,
            ParamKind::Number {
                value: 0.25,
                to: None,
                between: Vec::new(),
                min: 0.0,
                max: 1.0
            }
        );
        assert_eq!(&source[params[0].value_range.clone()], "0.25");
        assert_eq!(params[1].kind, ParamKind::Color([255, 128, 0]));
        assert_eq!(&source[params[1].value_range.clone()], "#ff8000");
        assert_eq!(params[1].kind.text(), "#ff8000");
    }

    #[test]
    fn a_malformed_param_is_an_error_on_its_line() {
        let error = compile("\n// @param amount 0.25 1\n").err().unwrap();
        assert_eq!(error.line, Some(2));
        let error = compile("// @param amount 0 1 0\n").err().unwrap();
        assert_eq!(error.line, Some(1));
        let error = compile("// @color tint red\n").err().unwrap();
        assert_eq!(error.line, Some(1));
        let error = compile("// @toggle flip yes\n").err().unwrap();
        assert_eq!(error.line, Some(1));
    }

    #[test]
    fn values_are_read_from_text_by_kind() {
        let number = ParamKind::Number {
            value: 0.0,
            to: None,
            between: Vec::new(),
            min: 0.0,
            max: 1.0,
        };
        assert_eq!(
            number.with_text("5").map(|kind| kind.text()),
            Some("1".into())
        );
        assert_eq!(number.with_text("on"), None);
        assert_eq!(
            ParamKind::Color([0; 3]).with_text("#ff0080"),
            Some(ParamKind::Color([255, 0, 128]))
        );
        assert_eq!(
            ParamKind::Toggle(false).with_text("on"),
            Some(ParamKind::Toggle(true))
        );
    }

    #[test]
    fn numbers_are_written_to_the_step() {
        let text = |value, min, max| {
            ParamKind::Number {
                value,
                to: None,
                between: Vec::new(),
                min,
                max,
            }
            .text()
        };
        assert_eq!(text(0.25, 0.0, 1.0), "0.25");
        assert_eq!(text(0.0123, 0.0, 0.05), "0.0123");
        assert_eq!(text(9.0, 1.0, 64.0), "9");
        assert_eq!(text(9.5, 1.0, 64.0), "9.5");
        assert_eq!(text(240.2, 0.0, 1000.0), "240");
        assert_eq!(text(100.0, 0.0, 1000.0), "100");
        assert_eq!(text(-0.001, -1.0, 1.0), "0");
        assert_eq!(text(-0.5, -1.0, 1.0), "-0.5");
    }

    #[test]
    fn packed_params_are_where_the_shader_reads_them() {
        let source = "// @param a 1 0 2\n// @color b #ffffff\n// @toggle c on\n\
                      // @param d 1 0 2\n// @color e #000000\n// @color f #000000\n\
                      fn shade(uv: vec2f) -> vec4f { return src(uv); }";
        let compiled = compile(source).unwrap();
        let (_, uniform) = compiled
            .module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("SlParams"))
            .unwrap();
        let naga::TypeInner::Struct { members, span } = &uniform.inner else {
            panic!("the parameters are not a struct");
        };
        let expected = members
            .iter()
            .map(|member| member.offset as usize)
            .collect::<Vec<_>>();
        let offsets = packed(&compiled.params)
            .into_iter()
            .map(|(_, offset)| offset);
        assert_eq!(offsets.collect::<Vec<_>>(), expected);
        assert!(*span as usize <= PARAMS_SIZE);
    }

    #[test]
    fn time_in_a_comment_is_not_animation() {
        let source = "// u.time\nfn shade(uv: vec2f) -> vec4f { return src(uv); }";
        assert!(!compile(source).unwrap().animated);
        let source = "fn shade(uv: vec2f) -> vec4f { return src(uv + sin(u.time)); }";
        assert!(compile(source).unwrap().animated);
    }

    #[test]
    fn reading_the_previous_frame_is_feedback() {
        let source = "fn shade(uv: vec2f) -> vec4f { return mix(src(uv), prev(uv), 0.9); }";
        let compiled = compile(source).unwrap();
        assert!(compiled.feedback && compiled.animated);
        let source = "fn my_prev(uv: vec2f) -> vec4f { return src(uv); } // prev(uv)\n\
                      fn shade(uv: vec2f) -> vec4f { return my_prev(uv); }";
        let compiled = compile(source).unwrap();
        assert!(!compiled.feedback && !compiled.animated);
    }

    #[test]
    fn a_texture_line_names_a_picture() {
        let source = "// Grade.\n// @texture textures/teal orange.png\n\
                      fn shade(uv: vec2f) -> vec4f { return tex(uv) + tex_px(vec2i(0)); }";
        let texture = compile(source).unwrap().texture.unwrap();
        assert_eq!(texture.name, "textures/teal orange.png");
        assert_eq!(texture.line, 2);
        assert_eq!(
            &source[texture.range],
            "// @texture textures/teal orange.png"
        );
        assert_eq!(compile(PASSTHROUGH).unwrap().texture, None);

        let twice = "// @texture a.png\n// @texture b.png\n\
                     fn shade(uv: vec2f) -> vec4f { return tex(uv); }";
        assert_eq!(compile(twice).err().unwrap().line, Some(2));
        let unnamed = "// @texture\nfn shade(uv: vec2f) -> vec4f { return tex(uv); }";
        assert_eq!(compile(unnamed).err().unwrap().line, Some(1));
    }

    #[test]
    fn blurring_is_noticed() {
        let source = "fn shade(uv: vec2f) -> vec4f { return src_blur(uv, 8.0); }";
        assert!(compile(source).unwrap().blurs);
        assert!(!compile(PASSTHROUGH).unwrap().blurs);
        assert!(compile(SHOW).is_ok());
        assert!(compile(TIMELINE).is_ok());
    }

    #[test]
    fn every_shader_in_the_repo_compiles() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path
                .extension()
                .is_some_and(|extension| extension == "wgsl")
            {
                let source = std::fs::read_to_string(&path).unwrap();
                if let Err(error) = compile(&source) {
                    panic!("{}:\n{}", path.display(), error.message);
                }
            }
        }
    }

    #[test]
    fn timing_is_set_like_a_parameter_but_kept_from_the_shader() {
        let source = "// @texture a.mp4\n// @offset 2 -10 10\n// @param amount 0.5 0 1\n\
                      // @speed 9 0 4\n\
                      fn shade(uv: vec2f) -> vec4f { return tex(uv) * params.amount; }";
        let params = compile(source).unwrap().params;
        assert_eq!(number(&params, OFFSET), Some(2.0));
        assert_eq!(number(&params, SPEED), Some(4.0));
        assert_eq!(&source[params[0].value_range.clone()], "2");
        // What the shader reads is where it would be without them.
        assert_eq!(pack_params(&params, 0.0)[..4], 0.5f32.to_ne_bytes());
        assert_eq!(compile("// @offset 1\n").err().unwrap().line, Some(1));
    }

    #[test]
    fn a_change_goes_by_two_of_the_numbers() {
        let source = |line: &str| {
            format!(
                "// @param moment 0.5 0 1\n// @param seconds 1 0 5\n// @toggle soft on\n{line}\n\
                 fn shade(uv: vec2f) -> vec4f {{ return src(uv) * u.change; }}"
            )
        };
        let compiled = compile(&source("// @change moment seconds")).unwrap();
        assert!(compiled.positioned && !compiled.animated);
        let change = compiled.change.unwrap();
        assert_eq!(change.times(&compiled.params, 5.0), (2.0, 1.0));
        // One longer than the asset starts with it.
        assert_eq!(change.times(&compiled.params, 0.5), (0.0, 1.0));
        for wrong in [
            "// @change moment",
            "// @change moment soft",
            "// @change a b",
        ] {
            assert_eq!(compile(&source(wrong)).err().unwrap().line, Some(4));
        }
    }

    #[test]
    fn a_number_that_moves_is_written_with_an_arrow() {
        let source = "// @param level 0.2->1.5 0 1\n// @param moment 0.5 0 1\n\
                      // @param seconds 1 0 5\n// @change moment seconds\n";
        let mut params = parse_params(source).unwrap();
        // Both ends are kept within the slider's.
        assert_eq!(params[0].kind.text(), "0.2->1");
        assert_eq!(&source[params[0].value_range.clone()], "0.2->1.5");
        assert!(params[0].kind.moves() && !params[1].kind.moves());
        let level = |along: f32| {
            let bytes = pack_params(&params, along);
            f32::from_ne_bytes(bytes[..4].try_into().unwrap())
        };
        assert_eq!([level(0.0), level(0.5), level(1.0)], [0.2, 0.6, 1.0]);

        let set = |params: &mut Vec<Param>, name: &str, text: &str| {
            set_values(params, &[(name.to_string(), text.to_string())]);
        };
        set(&mut params, "level", "0.7->0.1");
        assert_eq!(params[0].kind.text(), "0.7->0.1");
        set(&mut params, "level", "0.3");
        assert_eq!(params[0].kind.text(), "0.3");
        set(&mut params, "level", "0.4->");
        assert_eq!(params[0].kind.text(), "0.3");
        // When a change happens cannot depend on how far the video is.
        set(&mut params, "moment", "0.1->0.9");
        assert_eq!(params[1].kind.text(), "0.1");
        for (wrong, line) in [
            (source.replace("moment 0.5", "moment 0->1"), 2),
            ("// @speed 1->2 0 4".to_string(), 1),
            ("// @param a 1-> 0 1".to_string(), 1),
        ] {
            assert_eq!(parse_params(&wrong).unwrap_err().line, Some(line));
        }
        let negative = parse_params("// @param x -0.5->-1 -1 1").unwrap();
        assert_eq!(negative[0].kind.text(), "-0.5->-1");
    }

    #[test]
    fn a_number_goes_through_points() {
        let source = "// @param level 0->0.8@25%->0.2@50%->1 0 1";
        let mut params = parse_params(source).unwrap();
        assert_eq!(params[0].kind.text(), "0->0.8@25%->0.2@50%->1");
        assert_eq!(params[0].kind.short_text(), "0->1");
        let along = |params: &[Param], along: f32| {
            let bytes = pack_params(params, along);
            let value = f32::from_ne_bytes(bytes[..4].try_into().unwrap());
            (value * 1000.0).round() / 1000.0
        };
        let at = [0.0, 0.125, 0.25, 0.375, 0.5, 0.75, 1.0];
        let values = [0.0, 0.4, 0.8, 0.5, 0.2, 0.6, 1.0];
        assert_eq!(at.map(|at| along(&params, at)), values);

        let mut set = |text: &str| {
            set_values(&mut params, &[("level".to_string(), text.to_string())]);
            (params[0].kind.text(), params[0].kind.moves())
        };
        // One that comes back to where it was moves all the same.
        assert_eq!(
            set("0.5->0.9@33.3333%->0.5"),
            ("0.5->0.9@33.333%->0.5".into(), true)
        );
        assert_eq!(
            set("0.5->0.5@10%->0.5"),
            ("0.5->0.5@10%->0.5".into(), false)
        );
        assert_eq!(set("0->7@10%->0").0, "0->1@10%->0");
        // Two at one place are a jump.
        assert_eq!(set("0->0@50%->1@50%->1").0, "0->0@50%->1@50%->1");
        assert_eq!([0.49, 0.5].map(|at| along(&params, at)), [0.0, 1.0]);
        for wrong in [
            "0->1->0",
            "0->1@50->0",
            "0->1@120%->0",
            "0->1@60%->1@40%->0",
            "0->1@50%",
            "0@10%->1",
        ] {
            assert_eq!(params[0].kind.with_text(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn points_stay_where_they_are_in_the_picture() {
        let trim = |text, part| trim_points(text, part);
        let text = "0->1@50%->0.2@75%->0";
        assert_eq!(
            trim(text, 0.25..1.0).unwrap(),
            "0->1@33.333%->0.2@66.667%->0"
        );
        assert_eq!(trim(text, 0.0..0.625).unwrap(), "0->1@80%->0");
        assert_eq!(trim(text, -1.0..1.0).unwrap(), "0->1@75%->0.2@87.5%->0");
        // What only has two ends goes from one to the other whatever the length is.
        for other in ["0->1", "0.5", "on", "#ff0000", "textures/a->b.png"] {
            assert_eq!(trim(other, 0.0..0.5), None);
        }

        let cut = |text, part| cut_out(text, part);
        assert_eq!(cut(text, 0.0..0.25).unwrap(), "0->0.5");
        assert_eq!(
            cut(text, 0.25..1.0).unwrap(),
            "0.5->1@33.333%->0.2@66.667%->0"
        );
        assert_eq!(cut("0->1", 0.5..1.0).unwrap(), "0.5->1");
        // A cut at a point, which is written a little beside its frame.
        let (text, frame) = ("0->0.51@36.667%->0.69@50%->0", 33.0 / 90.0);
        assert_eq!(cut(text, 0.0..frame).unwrap(), "0->0.51");
        assert_eq!(cut(text, frame..1.0).unwrap(), "0.51->0.69@21.053%->0");
        assert_eq!(cut("0->0@50%->1@50%->1", 0.0..0.5).unwrap(), "0->0");
        assert_eq!(cut("0->0@50%->1@50%->1", 0.5..1.0).unwrap(), "1->1");
        assert_eq!(cut("0.5", 0.5..1.0), None);
    }

    #[test]
    fn a_transition_is_told_from_other_shaders() {
        let source = "// @texture a.png\n// @param moment 0.5 0 1\n// @param seconds 0.8 0 5\n\
                      // @param soft 0.1 0 1\n// @fit fill\n// @change moment seconds\n";
        let seconds = transition_seconds(source).unwrap();
        assert!((seconds - 0.8).abs() < 1e-6);
        // Its place between two clips says the rest.
        let names = transition_params(source)
            .into_iter()
            .map(|param| param.name);
        assert_eq!(names.collect::<Vec<_>>(), ["soft"]);
        for line in ["// @texture a.png\n", "// @change moment seconds\n"] {
            assert_eq!(transition_seconds(&source.replace(line, "")), None);
        }
    }

    #[test]
    fn a_fit_is_one_of_three_words() {
        let mut params = parse_params("// @fit fit").unwrap();
        assert_eq!(fit(&params), Fit::Fit);
        set_values(&mut params, &[("@fit".to_string(), "stretch".to_string())]);
        assert_eq!(fit(&params), Fit::Stretch);
        assert_eq!(fit(&[]), Fit::Stretch);
        assert!(parse_params("// @fit cover").is_err());
    }
}
