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

pub struct Compiled {
    pub module: naga::Module,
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
    // The prelude goes after the file so that line numbers in errors are the file's own.
    let full = format!("{source}\n{PRELUDE}");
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
        animated: uses_time(source),
    })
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
