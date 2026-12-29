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

#[test]
fn multiline_collects_reversed_fields_and_retries_a_mismatching_line_as_a_header() {
    let matcher = Matchers::parse(&json!({
        "owner":"compiler", "fileLocation":["relative","${cwd}"],
        "pattern":[
            {"regexp":r"^(error|warning)\[([A-Z][0-9]+)\]: (.+)$","severity":1,"code":2,"message":3},
            {"regexp":r"^ --> (.+):([0-9]+):([0-9]+)$","file":1,"line":2,"column":3}
        ]
    })).unwrap().unwrap();
    assert_eq!(matcher.summary(), "compiler (2 lines)");
    let mut scan = matcher.scanner();
    assert!(scan.push("error[E1]: abandoned").is_none());
    assert!(scan.push("warning[W2]: новое имя").is_none());
    let issue = scan.push(" --> src/мой файл.rs:2:7").unwrap();
    assert_eq!(issue.file, "src/мой файл.rs");
    assert_eq!(issue.location, FileLocation::WorkingDirectory);
    assert_eq!(issue.diagnostic.range.start, Position::new(1, 6));
    assert_eq!(issue.diagnostic.message, "новое имя");
    assert_eq!(issue.diagnostic.code.as_deref(), Some("W2"));
    assert_eq!(issue.diagnostic.severity, DiagnosticSeverity::Warning);
    assert!(scan.push(" --> extra.rs:1:1").is_none());
    assert!(scan.push("error[E3]: next").is_none());
    assert_eq!(scan.push(" --> b.rs:1:1").unwrap().diagnostic.message, "next");
}

#[test]
fn multiline_loop_shares_only_the_header_and_resets_on_breaks_and_other_matches() {
    let matcher = Matchers::parse(&json!([{
        "severity":"info",
        "pattern":[
            {"regexp":"^file (.+)$","file":1},
            {"regexp":"^row ([0-9]+)$","line":1},
            {"regexp":r"^ *([0-9]+)(?: ([a-z]+) ([A-Z]+))?: (.+)$","column":1,
                "severity":2,"code":3,"message":4,"loop":true}
        ]
    }, "$gcc", "$tsc"]))
    .unwrap()
    .unwrap();
    let mut scan = matcher.scanner();
    assert!(scan.push("file a").is_none());
    assert!(scan.push("row 3").is_none());
    assert!(matcher.scanner().push("2: separate stream").is_none());
    let first = scan.push("1 warning W: bad").unwrap();
    assert_eq!(first.file, "a");
    assert_eq!(first.diagnostic.code.as_deref(), Some("W"));
    let second = scan.push("3: better").unwrap();
    assert_eq!(second.diagnostic.code, None);
    assert_eq!(second.diagnostic.range.start, Position::new(2, 2));
    assert_eq!(second.diagnostic.severity, DiagnosticSeverity::Information);
    assert!(scan.push("file b").is_none());
    assert!(scan.push("row 2").is_none());
    assert_eq!(scan.push("2: ok").unwrap().file, "b");
    assert_eq!(scan.push("a.c:1: error: gcc").unwrap().diagnostic.message, "gcc");
    assert!(scan.push("1: orphan").is_none());
    assert!(scan.push("file t").is_none());
    assert!(scan.push("t.ts(2,3): error TS44: tsc").unwrap().utf16);
    assert!(scan.push("row 3").is_none());
    assert!(scan.push("1: orphan").is_none());
    let oversized = "x".repeat(MAX_LINE + 1);
    for rejected in ["", "other", &oversized, "0: bad", "1 bogus X: bad", "1000001: bad"] {
        assert!(scan.push("file stale").is_none());
        assert!(scan.push("row 1").is_none());
        assert!(scan.push(rejected).is_none());
        assert!(scan.push("1: orphan").is_none());
    }
}

#[test]
fn multiline_validates_the_whole_definition_and_shares_one_regexp_budget() {
    let good = json!([
        {"regexp":"^file (.+)$","file":1},
        {"regexp":"^([0-9]+):(.+)$","line":1,"message":2}
    ]);
    let custom = json!({"pattern":good});
    assert!(Matchers::parse(&custom).is_ok());
    assert!(Matchers::parse(&json!([custom, custom])).is_err());
    for (i, key, value) in [
        (0, "loop", json!(true)),
        (1, "loop", json!("true")),
        (1, "file", json!(1)),
        (0, "message", json!(1)),
        (0, "file", json!(2)),
        (1, "line", json!(0)),
        (1, "endLine", json!(1)),
        (1, "regexp", json!("(.*)")),
        (0, "regexp", json!("(x)".repeat(15))),
        (0, "regexp", json!("x".repeat(1018) + "(x)")),
    ] {
        let mut bad = good.clone();
        bad[i][key] = value;
        assert!(Matchers::parse(&json!({"pattern":bad})).is_err(), "{bad}");
    }
    let mut too_many = good.as_array().unwrap().clone();
    too_many.resize(MAX_PATTERNS + 1, json!({"regexp":"^more$"}));
    for bad in [json!([]), json!(too_many), json!([good[0], null]), json!([good[1]])] {
        assert!(Matchers::parse(&json!({"pattern":bad})).is_err(), "{bad}");
    }
}
