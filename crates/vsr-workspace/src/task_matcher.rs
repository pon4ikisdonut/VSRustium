//! Bounded task matchers. Matching itself never consults the
//! filesystem. The caller resolves each path in the approved task's folder.
use regex::{Regex, RegexBuilder};
use serde_json::Value;
use std::sync::OnceLock;
use vsr_core::{Diagnostic, DiagnosticSeverity, Position, Range};

#[cfg(test)]
mod tests;

/// The maximum length of a single terminal line accepted by a matcher.
pub const MAX_LINE: usize = 8192;
const MAX_PATTERNS: usize = 6;
const MAX_REGEXP_BYTES: usize = 1024;
const MAX_CAPTURES: usize = 16;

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
    patterns: Vec<Pattern>,
    looping: bool,
    source: String,
    location: FileLocation,
    utf16: bool,
    fallback: DiagnosticSeverity,
}

#[derive(Debug)]
struct Pattern {
    regex: Regex,
    file: Option<usize>,
    line: Option<usize>,
    column: Option<usize>,
    severity: Option<usize>,
    code: Option<usize>,
    message: Option<usize>,
}

#[derive(Default)]
struct Fields<F> {
    file: Option<F>,
    row: Option<usize>,
    column: Option<usize>,
    severity: Option<DiagnosticSeverity>,
    code: Option<String>,
    message: Option<String>,
}

fn compile(pattern: &str) -> Result<Regex, String> {
    compile_part(pattern, 1)
}

// Divide the existing per-matcher budgets across the whole sequence.
fn compile_part(pattern: &str, count: usize) -> Result<Regex, String> {
    if pattern.is_empty()
        || pattern.len() > MAX_REGEXP_BYTES
        || pattern.contains(['\r', '\n', '\0'])
    {
        return Err("Expected a single-line regexp up to 1024 UTF-8 bytes".into());
    }
    let regex = RegexBuilder::new(pattern)
        .size_limit(128 * 1024 / count)
        .dfa_size_limit(64 * 1024 / count)
        .nest_limit(32)
        .build()
        .map_err(|_| "Invalid or oversized Rust regexp")?;
    if regex.captures_len() > MAX_CAPTURES + 1 || regex.is_match("") {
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
            patterns: vec![Pattern {
                regex,
                file: Some(1),
                line: Some(2),
                column: Some(3),
                severity: Some(4),
                code: tsc.then_some(5),
                message: Some(if tsc { 6 } else { 5 }),
            }],
            looping: false,
            source: name[1..].to_owned(),
            location: FileLocation::Auto,
            utf16: tsc,
            fallback: DiagnosticSeverity::Error,
        })
    }

    fn custom(value: &Value) -> Result<Self, String> {
        let object = value.as_object().ok_or("Expected a built-in name or one matcher object")?;
        if object.keys().any(|key| {
            !matches!(key.as_str(), "owner" | "source" | "severity" | "fileLocation" | "pattern")
        }) {
            return Err("Unsupported matcher option".into());
        }
        let (patterns, looping) = Pattern::sequence(&value["pattern"])?;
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
            patterns,
            looping,
        })
    }

    fn problem<'a>(&self, fields: Fields<&'a str>) -> Option<Problem<'a>> {
        let file = fields.file?;
        let row = fields.row?;
        let column = fields.column.unwrap_or(0);
        let level = fields.severity.unwrap_or(self.fallback);
        let range = Range::new(Position::new(row, column), Position::new(row, column + 1));
        let mut diagnostic =
            Diagnostic::new(range, level, fields.message?).with_source(&self.source);
        diagnostic.code = fields.code;
        Some(Problem { file, location: self.location, diagnostic, utf16: self.utf16 })
    }
}

impl Pattern {
    fn sequence(value: &Value) -> Result<(Vec<Self>, bool), String> {
        let parts = match value {
            Value::Array(parts) if (1..=MAX_PATTERNS).contains(&parts.len()) => parts.as_slice(),
            Value::Object(_) => std::slice::from_ref(value),
            _ => return Err(format!("Expected one pattern or 1 to {MAX_PATTERNS} pattern lines")),
        };
        let mut patterns = Vec::with_capacity(parts.len());
        let mut seen = std::collections::HashSet::new();
        let mut bytes = 0;
        let mut captures = 0;
        let mut looping = false;
        for (index, part) in parts.iter().enumerate() {
            let object = part.as_object().ok_or("Expected a pattern object")?;
            for key in object.keys() {
                match key.as_str() {
                    "regexp" => {}
                    "loop" => {
                        looping = part[key].as_bool().ok_or("Expected a boolean pattern.loop")?;
                        if looping && (index == 0 || index + 1 != parts.len()) {
                            return Err("Only the last line of a multiline pattern can loop".into());
                        }
                    }
                    "file" | "line" | "column" | "severity" | "code" | "message" => {
                        if !seen.insert(key.as_str()) {
                            return Err(format!("Duplicate pattern.{key} capture"));
                        }
                    }
                    _ => return Err("Unsupported pattern option".into()),
                }
            }
            let text = part["regexp"].as_str().ok_or("Missing pattern.regexp")?;
            bytes += text.len();
            if bytes > MAX_REGEXP_BYTES {
                return Err("Combined regexps exceed 1024 UTF-8 bytes".into());
            }
            let regex = compile_part(text, parts.len())?;
            captures += regex.captures_len() - 1;
            if captures > MAX_CAPTURES {
                return Err("Combined regexps exceed 16 capture groups".into());
            }
            let group = |field: &str| -> Result<Option<usize>, String> {
                object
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
            patterns.push(Self {
                file: group("file")?,
                line: group("line")?,
                column: group("column")?,
                severity: group("severity")?,
                code: group("code")?,
                message: group("message")?,
                regex,
            });
        }
        for required in ["file", "line", "message"] {
            if !seen.contains(required) {
                return Err(format!("Missing pattern.{required} capture"));
            }
        }
        Ok((patterns, looping))
    }

    fn parse<'a>(&self, line: &'a str) -> Option<Fields<&'a str>> {
        let captures = self.regex.captures(line)?;
        let text = |index| captures.get(index).map(|m| m.as_str());
        let number = |n: &str| n.parse::<usize>().ok()?.checked_sub(1).filter(|&v| v < 1_000_000);
        let mut fields = Fields::default();
        if let Some(index) = self.file {
            let file = text(index)?;
            if file.is_empty() || file.len() > 4096 || file.contains(char::is_control) {
                return None;
            }
            fields.file = Some(file);
        }
        if let Some(index) = self.line {
            fields.row = Some(number(text(index)?)?);
        }
        if let Some(value) = self.column.and_then(text) {
            fields.column = Some(number(value)?);
        }
        if let Some(value) = self.severity.and_then(text) {
            fields.severity = Some(severity(value)?);
        }
        if let Some(index) = self.message {
            let message = text(index)?.trim();
            if message.is_empty() {
                return None;
            }
            fields.message = Some(message.chars().take(1024).collect());
        }
        fields.code =
            self.code.and_then(text).filter(|s| !s.is_empty() && s.len() <= 64).map(str::to_owned);
        Some(fields)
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
                    return Err("Only one custom matcher per step is supported".into());
                }
                let rule = Rule::custom(value)?;
                let description = match (rule.patterns.len(), rule.looping) {
                    (1, _) => "single line".to_owned(),
                    (n, false) => format!("{n} lines"),
                    (n, true) => format!("{n} lines, repeating last line"),
                };
                names.push(format!("{} ({description})", rule.source));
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

    /// Stateless matching for standalone diagnostics only.
    #[must_use]
    pub fn match_line<'a>(&self, line: &'a str) -> Option<Problem<'a>> {
        if line.is_empty() || line.len() > MAX_LINE {
            return None;
        }
        self.rules
            .iter()
            .filter(|rule| rule.patterns.len() == 1)
            .find_map(|rule| rule.problem(rule.patterns[0].parse(line)?))
    }

    /// Start a fresh scan for one command's output. No partial captures live
    /// on the shared, compiled matcher or migrate to another run.
    #[must_use]
    pub fn scanner(&self) -> Scanner<'_> {
        Scanner {
            matchers: self,
            sequence: self.rules.iter().find(|rule| rule.patterns.len() > 1),
            next: 0,
            prefix: Fields::default(),
        }
    }
}

pub struct Scanner<'m> {
    matchers: &'m Matchers,
    sequence: Option<&'m Rule>,
    next: usize,
    prefix: Fields<String>,
}

impl Scanner<'_> {
    /// Feed consecutive physical lines, including an empty line for a rejected
    /// or missing record. A standalone diagnostic always interrupts a group.
    pub fn push<'a>(&'a mut self, line: &'a str) -> Option<Problem<'a>> {
        let single = self.matchers.match_line(line);
        let Some(rule) = self.sequence else { return single };
        if single.is_some() || line.is_empty() || line.len() > MAX_LINE {
            self.next = 0;
            self.prefix = Fields::default();
            return single;
        }
        let mut fields = match rule.patterns[self.next].parse(line) {
            Some(fields) => fields,
            None if self.next > 0 => {
                // This line may already be the next group's header.
                self.next = 0;
                self.prefix = Fields::default();
                rule.patterns[0].parse(line)?
            }
            None => return None,
        };
        if self.next + 1 < rule.patterns.len() {
            if self.next == 0 {
                self.prefix = Fields::default();
            }
            self.prefix.file = fields.file.map(str::to_owned).or(self.prefix.file.take());
            self.prefix.row = fields.row.or(self.prefix.row);
            self.prefix.column = fields.column.or(self.prefix.column);
            self.prefix.severity = fields.severity.or(self.prefix.severity);
            self.prefix.message = fields.message.or(self.prefix.message.take());
            self.prefix.code = fields.code.or(self.prefix.code.take());
            self.next += 1;
            return None;
        }
        // A loop repeats only the final pattern. Never inherit values from
        // the previous iteration's optional captures.
        if !rule.looping {
            self.next = 0;
        }
        fields.file = fields.file.or(self.prefix.file.as_deref());
        fields.row = fields.row.or(self.prefix.row);
        fields.column = fields.column.or(self.prefix.column);
        fields.severity = fields.severity.or(self.prefix.severity);
        fields.message = fields.message.or_else(|| self.prefix.message.clone());
        fields.code = fields.code.or_else(|| self.prefix.code.clone());
        rule.problem(fields)
    }
}
