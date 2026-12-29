//! A bounded lexical match on one absolute file path. No directory search,
//! shell expansion, filesystem access or regular expressions.
const MAX_PATH: usize = 4096;
const MAX_PATTERN: usize = 256;
const MAX_SEGMENTS: usize = 32;

fn drive(path: &str) -> bool {
    matches!(path.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b':', b'/', ..])
}

fn split_root(path: &str) -> (&str, &str) {
    if drive(path) {
        path.split_at(3)
    } else if path.starts_with('/') {
        path.split_at(1)
    } else {
        ("", path)
    }
}

fn valid(path: &str) -> bool {
    let (_, relative) = split_root(path);
    !path.contains('\\')
        && !path.contains(char::is_control)
        && !relative.contains(':')
        && relative.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

pub(super) fn local_path(uri: &str) -> Option<String> {
    let path = decoded(uri)?;
    valid(&path).then_some(path)
}

fn decoded(uri: &str) -> Option<String> {
    if uri.len() > 3 * MAX_PATH + 7 || uri.contains(' ') {
        return None;
    }
    let mut path = crate::client::workspace::decode_file_path(uri)?;
    if path.len() > MAX_PATH {
        return None;
    }
    // The URI path has one extra slash before a Windows drive letter.
    if drive(&path[1..]) {
        path.remove(0);
    }
    Some(path)
}

// Keep exactly one trailing separator so /src cannot include /src2.
// The base is a literal directory, not part of the glob syntax.
fn directory(uri: &str) -> Option<String> {
    let mut path = decoded(uri)?;
    if path == "/" || (drive(&path) && path.len() == 3) {
        return Some(path);
    }
    if path.ends_with('/') {
        path.pop();
    }
    if !valid(&path) {
        return None;
    }
    path.push('/');
    Some(path)
}

pub(super) struct Pattern {
    base: Option<String>,
    glob: String,
    extensions: Vec<String>,
}

impl Pattern {
    pub(super) fn parse(text: &str) -> Option<Self> {
        if !(text == "**" || text.starts_with("**/") || text.starts_with('/') || drive(text)) {
            return None;
        }
        Self::compile(text, None)
    }

    pub(super) fn relative(uri: &str, text: &str) -> Option<Self> {
        if text.starts_with('/') || drive(text) {
            return None;
        }
        Self::compile(text, Some(directory(uri)?))
    }

    fn compile(text: &str, base: Option<String>) -> Option<Self> {
        if text.len() > MAX_PATTERN || !valid(text) {
            return None;
        }
        // Only a single trailing list of literal extensions. Do not expand
        // braces into a product of candidate paths.
        let (glob, extensions) = if let Some((head, list)) = text.split_once(".{") {
            let extensions: Vec<_> =
                list.strip_suffix('}')?.split(',').map(str::to_owned).collect();
            if !(2..=8).contains(&extensions.len())
                || extensions.iter().any(|e| {
                    e.is_empty()
                        || !e.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_+".contains(&b))
                })
            {
                return None;
            }
            (format!("{head}."), extensions)
        } else {
            (text.to_owned(), Vec::new())
        };
        if glob.contains(['[', ']', '{', '}'])
            || glob.split('/').count() > MAX_SEGMENTS
            || glob.split('/').any(|part| part != "**" && part.contains("**"))
        {
            return None;
        }
        Some(Self { base, glob, extensions })
    }

    pub(super) fn matches(&self, path: &str, budget: &mut usize) -> bool {
        let path = if let Some(base) = &self.base {
            *budget = budget.saturating_sub(base.len().min(path.len()));
            if *budget == 0 {
                return false;
            }
            let Some(relative) = path.strip_prefix(base.as_str()) else { return false };
            if relative.is_empty() {
                return false;
            }
            relative
        } else {
            path
        };
        let (anchor, glob) = split_root(&self.glob);
        let (root, mut path) = split_root(path);
        if !anchor.is_empty() && anchor != root {
            return false;
        }
        if !self.extensions.is_empty() {
            let Some((_, ext)) = path.rsplit_once('.') else { return false };
            if !self.extensions.iter().any(|s| s == ext) {
                return false;
            }
            path = &path[..path.len() - ext.len()];
        }
        // Work backwards: most selectors constrain the filename and have
        // an unconstrained directory prefix.
        sequence(glob.rsplit('/'), path.rsplit('/'), "**", budget, |part, name, budget| {
            if !part.contains(['*', '?']) {
                return part == name;
            }
            sequence(part.chars(), name.chars(), '*', budget, |p, c, _| p == '?' || p == c)
        })
    }
}

// Keep only the most recent star. If the literal suffix fails, let that
// star consume one more item. Iterator checkpoints are slices, not copies
// of the strings. All providers share a work budget per document check.
fn sequence<T: Copy + PartialEq, I: Iterator<Item = T> + Clone>(
    mut pattern: I,
    mut input: I,
    star: T,
    budget: &mut usize,
    equal: impl Fn(T, T, &mut usize) -> bool,
) -> bool {
    let mut retry = None;
    while *budget > 0 {
        *budget -= 1;
        let token = pattern.next();
        if token.as_ref() == Some(&star) {
            retry = Some((pattern.clone(), input.clone()));
            continue;
        }
        match (token, input.next()) {
            (None, None) => return true,
            (Some(p), Some(c)) if equal(p, c, budget) => continue,
            _ => {}
        }
        let Some((rest, consumed)) = &mut retry else { return false };
        if consumed.next().is_none() {
            return false;
        }
        pattern = rest.clone();
        input = consumed.clone();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inlay_uri_requires_a_local_absolute_path_and_decodes_once() {
        assert_eq!(local_path("file:///C%3A/a%20b/%23%25.rs").as_deref(), Some("C:/a b/#%.rs"));
        assert_eq!(local_path("file:///src/%252F%C3%A9").as_deref(), Some("/src/%2Fé"));
        for uri in [
            "untitled:file.rs",
            "file:path",
            "file://server/path",
            "file:////host/file",
            "file:///../x",
            "file:///x/%2e%2E/y",
            "file:///./x",
            "file:///x//a.rs",
            "file:///x?a",
            "file:///x#a",
            "file:///bad name",
            "file:///a%2fb",
            "file:///a%5Cb",
            "file:///a\\b",
            "file:///a%00b",
            "file:///a%ffb",
            "file:///C:/x:stream",
            "file:///C:/",
            "file:///",
            "file:///x%",
            "file:///x%4g",
        ] {
            assert!(local_path(uri).is_none(), "{uri}");
        }
        assert!(local_path(&format!("file:///{}", "a".repeat(MAX_PATH))).is_none());
    }

    #[test]
    fn inlay_relative_globs_match_only_below_the_literal_decoded_directory() {
        let matches = |uri, glob, file| {
            Pattern::relative(uri, glob).unwrap().matches(&local_path(file).unwrap(), &mut 4096)
        };
        let base = "file:///work/%E6%97%A5%20%23%25/src/";
        assert!(matches(base, "*.rs", "file:///work/日%20%23%25/src/a.rs"));
        assert!(!matches(base, "*.rs", "file:///work/日%20%23%25/src/sub/a.rs"));
        assert!(!matches(base, "**", "file:///work/日%20%23%25/src2/a.rs"));
        assert!(!matches(base, "**", "file:///work/日%20%23%25/src"));
        assert!(matches("file:///C%3A/work", "src/**/?.{rs,go}", "file:///C:/work/src/x/🦀.rs"));
        assert!(!matches("file:///C%3A/work", "**/*.rs", "file:///D:/work/src/x/🦀.rs"));
        assert!(matches("file:///C:/", "src/*.go", "file:///C:/src/f.go"));
        assert!(matches("file:///", "src/*.go", "file:///src/f.go"));
        assert!(!matches("file:///", "**", "file:///C:/src/f.go"));
        assert!(matches("file:///work/%252F", "a.txt", "file:///work/%252F/a.txt"));
        assert!(!matches("file:///work/*", "**", "file:///work/other/a.txt"));
        let mut budget = 1;
        assert!(!Pattern::relative(base, "**")
            .unwrap()
            .matches("/work/日 #%/src/a.rs", &mut budget));
        assert_eq!(budget, 0);
    }

    #[test]
    fn inlay_relative_globs_reject_invalid_bases_and_non_relative_patterns() {
        for uri in [
            "untitled:///project",
            "file://server/path",
            "file:////",
            "file:////server/root",
            "file:relative",
            "file:///project//",
            "file:///a/../b",
            "file:///a/%2e",
            "file:///a%2fb",
            "file:///a%5Cb",
            "file:///a%00b",
            "file:///a%ffb",
            "file:///a%f",
            "file:///a?b",
            "file:///a#b",
            "file:///a b",
            "file:///C://",
        ] {
            assert!(Pattern::relative(uri, "**").is_none(), "{uri}");
        }
        for glob in
            ["", "/", "/x", "C:/x", "C:x", "src/./x", "../x", "x//y", r"x\y", "x/**x", "[ab]"]
        {
            assert!(Pattern::relative("file:///work", glob).is_none(), "{glob}");
        }
        assert!(Pattern::relative("file:///work", &"x".repeat(MAX_PATTERN + 1)).is_none());
    }

    #[test]
    fn inlay_globstars_do_not_turn_roots_into_directory_names() {
        for (glob, path, expected) in [
            ("**/*.rs", "/main.rs", true),
            ("**/*/*.rs", "/main.rs", false),
            ("**/*/*.rs", "D:/main.rs", false),
            ("**/src/*.rs", "/src/sub/main.rs", false),
            ("**/src/**/*.rs", "/src/main.rs", true),
            ("**/src/**/*.rs", "D:/proj/src/sub/main.rs", true),
            ("**/src/**/*.rs", "D:/proj/src/sub/main.RS", false),
            ("**/src/**/a*/b?.{js,jsx,ts}", "/src/a/b🦀.jsx", true),
            ("**/src/**/a*/b?.{js,jsx,ts}", "/src/x/a/x/abc/bé.ts", true),
            ("**/src/**/a*/b?.{js,jsx,ts}", "/src/a/b12.ts", false),
            ("**/*test*x.*", "/work/a-test-test-x.js", true),
            ("C:/project/*.txt", "C:/project/a.txt", true),
            ("C:/project/*.txt", "D:/project/a.txt", false),
            ("/src/*.txt", "D:/src/a.txt", false),
            ("/src/*.txt", "/other/src/a.txt", false),
            ("/src/*.txt", "/src/a.txt", true),
        ] {
            assert_eq!(
                Pattern::parse(glob).unwrap().matches(path, &mut 4096),
                expected,
                "{glob} {path}"
            );
        }
    }

    #[test]
    fn inlay_patterns_reject_ambiguous_syntax_and_bound_work() {
        for glob in [
            "",
            "relative/file",
            "*.rs",
            "../*.rs",
            "**//a",
            "**/../a",
            "**/./a",
            "//server/share",
            r"C:\src\*",
            "**/x**y",
            "**/***/x",
            "**/[a-z]",
            "**/*.{rs}",
            "**/*.{a,,b}",
            "**/*.{a,b}{c,d}",
            "**/*.{a,b,c,d,e,f,g,h,i}",
            "**/*.{a/*,b}",
        ] {
            assert!(Pattern::parse(glob).is_none(), "{glob}");
        }
        assert!(Pattern::parse(&format!("**/{}", "a".repeat(MAX_PATTERN))).is_none());
        assert!(Pattern::parse(&format!("**/{}a", "x/".repeat(MAX_SEGMENTS))).is_none());
        let mut budget = 32;
        let pattern = Pattern::parse("**/*a*a*a*b*").unwrap();
        assert!(!pattern.matches(&format!("/{}", "a".repeat(1024)), &mut budget));
        assert_eq!(budget, 0);
    }
}
