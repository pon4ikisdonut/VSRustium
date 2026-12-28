use super::*;
use serde_json::json;

#[test]
fn builtins_support_drive_letters_spaces_missing_gcc_columns_and_both_tsc_formats() {
    let matcher = Matchers::parse(&json!(["$gcc", "$tsc"])).unwrap().unwrap();
    let fatal =
        matcher.match_line(r"C:\src dir\main.c:12:4: fatal error: include file missing").unwrap();
    assert_eq!(fatal.file, r"C:\src dir\main.c");
    assert_eq!(fatal.diagnostic.range.start, Position::new(11, 3));
    assert_eq!(fatal.diagnostic.severity, DiagnosticSeverity::Error);
    assert_eq!(fatal.diagnostic.message, "include file missing");
    let note = matcher.match_line("lib/a.c:7: note: see declaration").unwrap();
    assert_eq!(note.diagnostic.range.start, Position::new(6, 0));
    assert_eq!(note.diagnostic.severity, DiagnosticSeverity::Information);
    for line in [
        "src/моё имя.ts(3,6): error TS2322: wrong type",
        "src/моё имя.ts:3:6 - error TS2322: wrong type",
    ] {
        let issue = matcher.match_line(line).unwrap();
        assert_eq!(issue.file, "src/моё имя.ts");
        assert_eq!(issue.diagnostic.code.as_deref(), Some("TS2322"));
        assert_eq!(issue.diagnostic.range.start, Position::new(2, 5));
        assert!(issue.utf16);
    }
    for malformed in [
        "lib/a.c:0:7: error: zero",
        "lib/a.c:1:0: warning: zero",
        "lib/a.c:9:1: progress: none",
        "src/file.ts(2,4): error: no TS code",
        "lib/a.c:18446744073709551616:2: fatal error: overflow",
    ] {
        assert!(matcher.match_line(malformed).is_none(), "{malformed}");
    }
}

#[test]
fn custom_single_line_matcher_validates_capture_numbers_and_default_severity() {
    let config = json!({
        "owner":"my-tool",
        "fileLocation":["relative","${workspaceFolder}"],
        "pattern":{
            "regexp":r"^(.+?)\|([0-9]+)\|([0-9]+)\|(WARN|ERROR)\|([A-Z][0-9]+)\|(.+)$",
            "file":1, "line":2, "column":3, "severity":4, "code":5, "message":6
        }
    });
    let matcher = Matchers::parse(&config).unwrap().unwrap();
    let issue = matcher.match_line("name.txt|8|2|WARN|E42|wrong field").unwrap();
    assert_eq!(issue.location, FileLocation::Workspace);
    assert_eq!(issue.diagnostic.source.as_deref(), Some("my-tool"));
    assert_eq!(issue.diagnostic.severity, DiagnosticSeverity::Warning);
    assert_eq!(issue.diagnostic.code.as_deref(), Some("E42"));
    assert_eq!(issue.diagnostic.message, "wrong field");
    let simple = json!({
        "severity":"warning",
        "pattern":{"regexp":"^([^:]+):([0-9]+):(.+)$","file":1,"line":2,"message":3}
    });
    let matcher = Matchers::parse(&simple).unwrap().unwrap();
    assert_eq!(
        matcher.match_line("a.c:1:message").unwrap().diagnostic.severity,
        DiagnosticSeverity::Warning
    );
    for key in ["file", "line", "column", "severity", "code", "message"] {
        let mut malformed = config.clone();
        malformed["pattern"][key] = json!(7);
        assert!(Matchers::parse(&malformed).is_err());
    }
}

#[test]
fn unsupported_or_expensive_patterns_never_silently_match_a_subset() {
    assert!(Matchers::parse(&json!([])).unwrap().is_none());
    for unsupported in [
        json!("$tsc-watch"),
        json!(["$gcc", "$unknown"]),
        json!({"base":"$gcc"}),
        json!({"pattern":[{"regexp":"foo"}]}),
        json!({"background":{}, "pattern":{}}),
        json!(["$gcc", "$tsc", "$gcc", "$gcc", "$tsc"]),
    ] {
        assert!(Matchers::parse(&unsupported).is_err(), "{unsupported}");
    }
    for regexp in [
        String::new(),
        "(?=lookahead)".into(),
        "(.*)".into(),
        "x".repeat(1025),
        "(".repeat(36) + "x" + &")".repeat(36),
        "(ab){900000}".into(),
    ] {
        assert!(compile(&regexp).is_err());
    }
    let matcher = Matchers::parse(&json!("$gcc")).unwrap().unwrap();
    assert!(matcher.match_line(&format!("x.c:1:1: warning: {}", "a".repeat(MAX_LINE))).is_none());
}
