//! Bounded single-line task matchers. Matching itself never consults the
//! filesystem. The caller resolves each path in the approved task's folder.
use regex::{Regex, RegexBuilder};
use serde_json::Value;
use std::sync::OnceLock;
use vsr_core::{Diagnostic, DiagnosticSeverity, Position, Range};

#[cfg(test)]
mod tests;

/// The maximum length of a single terminal line accepted by a matcher.
pub const MAX_LINE: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileLocation {
    /// Absolute paths or paths relative to the actual command directory.
    Auto,
    Absolute,
    Workspace,
    WorkingDirectory,
}

#[derive(Debug)]
pub struct Problem<'a> {
    pub file: &'a str,
    pub location: FileLocation,
    pub diagnostic: Diagnostic,
    /// TypeScript columns count UTF-16 code units, not Unicode scalars.
    pub utf16: bool,
}

#[derive(Debug)]
pub struct Matchers {
    rules: Vec<Rule>,
    summary: String,
}

#[derive(Debug)]
struct Rule {
    regex: Regex,
    source: String,
    location: FileLocation,
    utf16: bool,
    fallback: DiagnosticSeverity,
    file: usize,
    line: usize,
    column: Option<usize>,
    severity: Option<usize>,
    code: Option<usize>,
    message: usize,
}

fn compile(pattern: &str) -> Result<Regex, String> {
    if pattern.is_empty() || pattern.len() > 1024 || pattern.contains(['\r', '\n', '\0']) {
        return Err("Expected a single-line regexp up to 1024 UTF-8 bytes".into());
    }
    let regex = RegexBuilder::new(pattern)
        .size_limit(128 * 1024)
        .dfa_size_limit(64 * 1024)
        .nest_limit(32)
        .build()
        .map_err(|_| "Invalid or oversized Rust regexp")?;
    if regex.captures_len() > 17 || regex.is_match("") {
        return Err("Expected a nonempty match and at most 16 capture groups".into());
    }
    Ok(regex)
}

fn severity(value: &str) -> Option<DiagnosticSeverity> {
    Some(match value.trim().to_ascii_lowercase().as_str() {
        "fatal error" | "error" => DiagnosticSeverity::Error,
        "warning" | "warn" => DiagnosticSeverity::Warning,
        "note" | "info" | "information" | "remark" => DiagnosticSeverity::Information,
        "hint" => DiagnosticSeverity::Hint,
        _ => return None,
    })
}

fn label(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .filter(|text| {
            !text.trim().is_empty() && text.len() <= 64 && !text.contains(char::is_control)
        })
        .ok_or_else(|| "Expected a short source or owner name".into())
}

impl Rule {
    fn builtin(name: &str, pretty: bool) -> Result<Self, String> {
        static GCC: OnceLock<Result<Regex, String>> = OnceLock::new();
        static TSC: OnceLock<Result<Regex, String>> = OnceLock::new();
        static PRETTY: OnceLock<Result<Regex, String>> = OnceLock::new();
        let tsc = name == "$tsc";
        let regex = match (name, pretty) {
            ("$gcc", false) => GCC.get_or_init(|| compile(
                r"^(.+?):([0-9]+)(?::([0-9]+))?:[ \t]*(fatal error|error|warning|note|remark):[ \t]*(.+)$",
            )),
            ("$tsc", false) => TSC.get_or_init(|| compile(
                r"^(.+?)\(([0-9]+),([0-9]+)\):[ \t]*(error|warning|info)[ \t]+(TS[0-9]+):[ \t]*(.+)$",
            )),
            ("$tsc", true) => PRETTY.get_or_init(|| compile(
                r"^(.+?):([0-9]+):([0-9]+)[ \t]+-[ \t]+(error|warning|info)[ \t]+(TS[0-9]+):[ \t]*(.+)$",
            )),
            _ => return Err("Supported built-ins are $gcc and $tsc".into()),
        }.clone()?;
        Ok(Self {
            regex,
            source: name[1..].to_owned(),
            location: FileLocation::Auto,
            utf16: tsc,
            fallback: DiagnosticSeverity::Error,
            file: 1,
            line: 2,
            column: Some(3),
            severity: Some(4),
            code: tsc.then_some(5),
            message: if tsc { 6 } else { 5 },
        })
    }

    fn custom(value: &Value) -> Result<Self, String> {
        let object = value.as_object().ok_or("Expected a built-in name or one matcher object")?;
        if object.keys().any(|key| {
            !matches!(key.as_str(), "owner" | "source" | "severity" | "fileLocation" | "pattern")
        }) {
            return Err(
                "Unsupported matcher option. Only single-line matchers are supported".into()
            );
        }
        let pattern = value["pattern"].as_object().ok_or("Expected a single pattern object")?;
        if pattern.keys().any(|key| {
            !matches!(
                key.as_str(),
                "regexp" | "file" | "line" | "column" | "severity" | "code" | "message"
            )
        }) {
            return Err("Unsupported capture or multiline pattern".into());
        }
        let regex = compile(value["pattern"]["regexp"].as_str().ok_or("Missing pattern.regexp")?)?;
        let group = |field: &str| -> Result<Option<usize>, String> {
            pattern
                .get(field)
                .map(|number| {
                    number
                        .as_u64()
                        .filter(|&n| n > 0 && n < regex.captures_len() as u64)
                        .map(|n| n as usize)
                        .ok_or_else(|| format!("Invalid pattern.{field} capture"))
                })
                .transpose()
        };
        let location = match value.get("fileLocation") {
            None => FileLocation::Workspace,
            Some(Value::String(mode)) if mode == "absolute" => FileLocation::Absolute,
            Some(Value::String(mode)) if mode == "autoDetect" => FileLocation::Auto,
            Some(Value::String(mode)) if mode == "relative" => FileLocation::Workspace,
            Some(Value::Array(pair)) if pair.len() == 2 && pair[0] == "relative" => {
                match pair[1].as_str() {
                    Some("${workspaceFolder}") => FileLocation::Workspace,
                    Some("${cwd}") => FileLocation::WorkingDirectory,
                    _ => return Err("Unsupported relative fileLocation base".into()),
                }
            }
            _ => return Err("Unsupported fileLocation".into()),
        };
        let source = value.get("source").map(label).transpose()?;
        let owner = value.get("owner").map(label).transpose()?;
        let fallback = match value.get("severity") {
            Some(v) => v.as_str().and_then(severity).ok_or("Unknown matcher severity")?,
            None => DiagnosticSeverity::Error,
        };
        Ok(Self {
            source: source.or(owner).unwrap_or("custom").to_owned(),
            location,
            utf16: false,
            fallback,
            file: group("file")?.ok_or("Missing pattern.file capture")?,
            line: group("line")?.ok_or("Missing pattern.line capture")?,
            column: group("column")?,
            severity: group("severity")?,
            code: group("code")?,
            message: group("message")?.ok_or("Missing pattern.message capture")?,
            regex,
        })
    }

    fn parse<'a>(&self, line: &'a str) -> Option<Problem<'a>> {
        let captures = self.regex.captures(line)?;
        let text = |index| captures.get(index).map(|m| m.as_str());
        let number = |n: &str| n.parse::<usize>().ok()?.checked_sub(1).filter(|&v| v < 1_000_000);
        let file = text(self.file)?;
        let message = text(self.message)?.trim();
        if file.is_empty()
            || file.len() > 4096
            || message.is_empty()
            || file.contains(char::is_control)
        {
            return None;
        }
        let row = number(text(self.line)?)?;
        let column = match self.column.and_then(text) {
            Some(value) => number(value)?,
            None => 0,
        };
        let level = match self.severity.and_then(text) {
            Some(value) => severity(value)?,
            None => self.fallback,
        };
        let range = Range::new(Position::new(row, column), Position::new(row, column + 1));
        let mut diagnostic =
            Diagnostic::new(range, level, message.chars().take(1024).collect::<String>())
                .with_source(&self.source);
        diagnostic.code =
            self.code.and_then(text).filter(|s| !s.is_empty() && s.len() <= 64).map(str::to_owned);
        Some(Problem { file, location: self.location, diagnostic, utf16: self.utf16 })
    }
}

impl Matchers {
    /// Parse one matcher or a small ordered list. Never silently ignore part
    /// of a configuration. An empty array explicitly disables matching.
    pub fn parse(config: &Value) -> Result<Option<Self>, String> {
        let items = match config {
            Value::Array(items) if items.is_empty() => return Ok(None),
            Value::Array(items) if items.len() <= 4 => items.as_slice(),
            Value::Array(_) => return Err("Expected at most four problem matchers".into()),
            single => std::slice::from_ref(single),
        };
        let mut rules = Vec::new();
        let mut names = Vec::new();
        let mut custom = false;
        for value in items {
            if let Some(name) = value.as_str() {
                rules.push(Rule::builtin(name, false)?);
                if name == "$tsc" {
                    rules.push(Rule::builtin(name, true)?);
                }
                names.push(name.to_owned());
            } else {
                if custom {
                    return Err("Only one custom pattern per step is supported".into());
                }
                let rule = Rule::custom(value)?;
                names.push(format!("{} (single line)", rule.source));
                rules.push(rule);
                custom = true;
            }
        }
        Ok(Some(Self { rules, summary: names.join(", ") }))
    }

    #[must_use]
    pub fn summary(&self) -> &str {
        &self.summary
    }

    #[must_use]
    pub fn match_line<'a>(&self, line: &'a str) -> Option<Problem<'a>> {
        if line.is_empty() || line.len() > MAX_LINE {
            return None;
        }
        self.rules.iter().find_map(|rule| rule.parse(line))
    }
}
