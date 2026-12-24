//! Turns a shader file from `shaders/` into a validated naga module.

pub const PRELUDE: &str = include_str!("prelude.wgsl");

/// What the preview shows when asked to bypass the selected shader.
pub const PASSTHROUGH: &str = "fn shade(uv: vec2f) -> vec4f { return src(uv); }";

pub const TEMPLATE: &str = "\
// The asset at this pixel, unchanged. See shaders/README.md for what's available.
fn shade(uv: vec2f) -> vec4f {
    return src(uv);
}
";

/// How many parameters a shader can declare.
pub const MAX_PARAMS: usize = 16;

/// A number a shader declares with `// @param name default min max`, which the app shows as a
/// slider and the shader reads as `params.name`.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: String,
    pub value: f32,
    pub min: f32,
    pub max: f32,
    /// Byte range of the default in the shader file, which is where a new value is written.
    pub value_range: std::ops::Range<usize>,
}

impl Param {
    /// The distance between two positions of the slider: a round number near a hundredth of
    /// the range.
    pub fn step(&self) -> f32 {
        let range = self.max - self.min;
        if range <= 0.0 {
            return 1.0;
        }
        10f32.powf((range / 100.0).log10().floor())
    }

    /// `value` as it is shown and written to the file, with the digits the step calls for.
    pub fn format(&self, value: f32) -> String {
        let decimals = (-self.step().log10().floor()).clamp(0.0, 6.0) as usize;
        let text = format!("{value:.decimals$}");
        let text = match text.contains('.') {
            true => text.trim_end_matches('0').trim_end_matches('.'),
            false => text.as_str(),
        };
        // No "-0".
        text.strip_prefix('-')
            .filter(|digits| digits.parse() == Ok(0.0f32))
            .unwrap_or(text)
            .to_string()
    }
}

pub struct Compiled {
    pub module: naga::Module,
    pub params: Vec<Param>,
    /// Whether the output changes from frame to frame without the asset changing.
    pub animated: bool,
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

    let module = naga::front::wgsl::parse_str(&full)
        .map_err(|e| error(e.emit_to_string_with_path(&full, "shader"), e.location(&full)))?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&module)
    .map_err(|e| error(e.emit_to_string_with_path(&full, "shader"), e.location(&full)))?;

    Ok(Compiled {
        module,
        params,
        animated: uses_time(source),
    })
}

/// Reads the `// @param name default min max` lines of a shader.
pub fn parse_params(source: &str) -> Result<Vec<Param>, CompileError> {
    let mut params: Vec<Param> = Vec::new();
    let mut offset = 0;
    for (index, line) in source.split_inclusive('\n').enumerate() {
        let line_start = offset;
        offset += line.len();
        let Some(declaration) = line
            .trim_start()
            .strip_prefix("//")
            .and_then(|comment| comment.trim_start().strip_prefix("@param"))
        else {
            continue;
        };
        let error = |message: &str| CompileError {
            message: format!(
                "error: {message}\n\n    {}\n\nA parameter is declared as:\n\n    \
                 // @param name default min max",
                line.trim()
            ),
            line: Some(index as u32 + 1),
            range: Some(line_start..line_start + line.trim_end().len()),
        };

        let tokens = declaration.split_whitespace().collect::<Vec<_>>();
        let &[name, value, min, max] = tokens.as_slice() else {
            return Err(error("a parameter needs a name and three numbers"));
        };
        let is_identifier = name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !is_identifier {
            return Err(error("a parameter's name must be an identifier"));
        }
        if params.iter().any(|param| param.name == name) {
            return Err(error("this parameter is declared twice"));
        }
        if params.len() == MAX_PARAMS {
            return Err(error("a shader can declare at most 16 parameters"));
        }
        let (Ok(default), Ok(min), Ok(max)) =
            (value.parse::<f32>(), min.parse::<f32>(), max.parse::<f32>())
        else {
            return Err(error("the default, minimum and maximum must be numbers"));
        };
        if !(min < max) || !default.is_finite() {
            return Err(error("the minimum must be less than the maximum"));
        }
        // `value` is a slice of `source`, so its address gives its position.
        let value_start = value.as_ptr() as usize - source.as_ptr() as usize;
        params.push(Param {
            name: name.to_string(),
            value: default.clamp(min, max),
            min,
            max,
            value_range: value_start..value_start + value.len(),
        });
    }
    Ok(params)
}

/// The uniform that holds the parameters. It always has [`MAX_PARAMS`] fields, so that every
/// shader binds the same buffer.
fn params_declaration(params: &[Param]) -> String {
    let mut declaration = String::from("struct SlParams {\n");
    for index in 0..MAX_PARAMS {
        match params.get(index) {
            Some(param) => declaration.push_str(&format!("    {}: f32,\n", param.name)),
            None => declaration.push_str(&format!("    sl_unused_{index}: f32,\n")),
        }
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
    code_lines(source)
        .any(|line| ["u.time", "u.delta", "u.frame"].iter().any(|name| line.contains(name)))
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
        let source = "// @param amount 0.25 0 1\n\
                      fn shade(uv: vec2f) -> vec4f { return src(uv) * params.amount; }";
        let params = compile(source).unwrap().params;
        assert_eq!(params.len(), 1);
        assert_eq!((params[0].value, params[0].min, params[0].max), (0.25, 0.0, 1.0));
        assert_eq!(&source[params[0].value_range.clone()], "0.25");
    }

    #[test]
    fn a_malformed_param_is_an_error_on_its_line() {
        let error = compile("\n// @param amount 0.25 1\n").err().unwrap();
        assert_eq!(error.line, Some(2));
        let error = compile("// @param amount 0 1 0\n").err().unwrap();
        assert_eq!(error.line, Some(1));
    }

    #[test]
    fn values_are_formatted_to_the_step() {
        let param = |min, max| Param {
            name: String::new(),
            value: 0.0,
            min,
            max,
            value_range: 0..0,
        };
        assert_eq!(param(0.0, 1.0).format(0.25), "0.25");
        assert_eq!(param(0.0, 0.05).format(0.0123), "0.0123");
        assert_eq!(param(1.0, 64.0).format(9.0), "9");
        assert_eq!(param(1.0, 64.0).format(9.5), "9.5");
        assert_eq!(param(0.0, 1000.0).format(240.2), "240");
        assert_eq!(param(0.0, 1000.0).format(100.0), "100");
        assert_eq!(param(-1.0, 1.0).format(-0.001), "0");
        assert_eq!(param(-1.0, 1.0).format(-0.5), "-0.5");
    }

    #[test]
    fn time_in_a_comment_is_not_animation() {
        let source = "// u.time\nfn shade(uv: vec2f) -> vec4f { return src(uv); }";
        assert!(!compile(source).unwrap().animated);
        let source = "fn shade(uv: vec2f) -> vec4f { return src(uv + sin(u.time)); }";
        assert!(compile(source).unwrap().animated);
    }

    #[test]
    fn every_shader_in_the_repo_compiles() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|extension| extension == "wgsl") {
                let source = std::fs::read_to_string(&path).unwrap();
                if let Err(error) = compile(&source) {
                    panic!("{}:\n{}", path.display(), error.message);
                }
            }
        }
    }
}
