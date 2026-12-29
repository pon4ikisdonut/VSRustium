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
    valid(&path).then_some(path)
}

pub(super) struct Pattern {
    glob: String,
    extensions: Vec<String>,
}

impl Pattern {
    pub(super) fn parse(text: &str) -> Option<Self> {
        if text.len() > MAX_PATTERN
            || !valid(text)
            || !(text == "**" || text.starts_with("**/") || text.starts_with('/') || drive(text))
        {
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
        Some(Self { glob, extensions })
    }

    pub(super) fn matches(&self, path: &str, budget: &mut usize) -> bool {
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
