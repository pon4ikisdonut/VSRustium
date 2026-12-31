use super::{fuzzy_filter_files_by, fuzzy_filter_files_iter_by, fuzzy_score, FuzzyFileMatch};
use std::path::{Path, PathBuf};

// Keep the original stable sort as an independent ordering oracle and timing baseline.
fn full_sort(
    files: &[PathBuf],
    query: &str,
    limit: usize,
    mut display: impl FnMut(&Path) -> String,
) -> Vec<FuzzyFileMatch> {
    if limit == 0 {
        return Vec::new();
    }
    let query = query.trim().to_lowercase();
    let mut hits: Vec<_> = files
        .iter()
        .filter_map(|path| {
            let relative_path = display(path);
            let score = if query.is_empty() { 0 } else { fuzzy_score(&relative_path, &query)? };
            Some(FuzzyFileMatch { path: path.clone(), relative_path, score })
        })
        .collect();
    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.relative_path.len().cmp(&b.relative_path.len()))
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
    hits.truncate(limit);
    hits
}

fn files(count: usize) -> Vec<PathBuf> {
    let roots = ["Client", "Server", "包", "Инструменты", "Test", "🚀"];
    let names = ["main.rs", "main_test.rs", "İndex.rs", "café.rs", "язык.rs", "readme.md"];
    (0..count)
        .map(|i| {
            let n = (i * 7919) % count;
            let root = roots[n % roots.len()];
            let name = names[(n / roots.len()) % names.len()];
            PathBuf::from(format!("{root}/src/crate_{:05}/module_{}/{name}", n / 36, n % 17))
        })
        .collect()
}

fn label(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn quick_open_ranges_replay_directory_hits_exact_basenames_and_unicode_expansions() {
    for (text, query, expected) in [
        ("main/src/main.rs", "main.rs", vec!["main.rs"]),
        ("main/src/main.rs", "mn", vec!["m", "n"]),
        ("src/quick_open.rs", "s/qop", vec!["s", "/q", "op"]),
        ("İ/東京/🚀.rs", "i\u{307}/東🚀", vec!["İ/東", "🚀"]),
        ("İ/京.rs", "\u{307}京", vec!["İ", "京"]),
        ("K/ΟΣ", "k/ος", vec!["K/ΟΣ"]),
        ("папка/Я.rs", " Я.RS ", vec!["Я.rs"]),
        ("some/path", "", vec![]),
    ] {
        let ranges = super::fuzzy_file_ranges(text, query).unwrap();
        let parts = ranges.into_iter().map(|range| &text[range]).collect::<Vec<_>>();
        assert_eq!(parts, expected, "{text}: {query}");
    }
    assert!(super::fuzzy_file_ranges("root/file.txt", "zzz").is_none());
}

#[test]
fn bounded_ranking_matches_full_sort_across_queries_and_limits() {
    let mut paths = files(307);
    paths.extend(["main.rs", "Server/main.rs", "MAIN.RS", "😀/язык.rs"].map(PathBuf::from));
    for query in
        ["", "  ", "rs", "mRs", " MAIN.rs ", "Server/main.rs", "İ", "ЯЗ", "😀", "包", "é", "zzz"]
    {
        for limit in [0, 1, 2, 17, 100, paths.len() - 1, paths.len(), usize::MAX] {
            assert_eq!(
                fuzzy_filter_files_by(&paths, query, limit, label),
                full_sort(&paths, query, limit, label),
                "{query:?} with limit {limit}"
            );
        }
    }
    let exact = fuzzy_filter_files_by(&paths, "main.rs", 3, label);
    assert_eq!(exact[0].relative_path, "MAIN.RS");
    assert_eq!(exact[1].relative_path, "main.rs");
    assert_eq!(exact[2].relative_path, "Server/main.rs");
}

#[test]
fn equal_labels_keep_input_order_including_at_the_cutoff() {
    let paths = (0..240).rev().map(|n| PathBuf::from(format!("{n:03}"))).collect::<Vec<_>>();
    // The label may depend on previous calls. A late exact hit displaces the
    // last retained tie, even though its physical target sorts before the others.
    let mut seen = Vec::new();
    let hits = fuzzy_filter_files_by(&paths, "a", 100, |path| {
        seen.push(path.to_owned());
        String::from(if seen.len() == 240 { "a" } else { "root/a.rs" })
    });
    assert_eq!(seen, paths);
    assert_eq!(hits[0].path, paths[239]);
    for (hit, path) in hits[1..].iter().zip(&paths) {
        assert_eq!(&hit.path, path);
    }
    assert_eq!(hits.len(), 100);
}

#[test]
fn scope_and_exclusions_run_before_ranking_and_zero_limit_is_lazy() {
    let paths = ["a", "Skip/a", "Keep/a", "Keep/a.rs", "Keep/data.rs"].map(PathBuf::from);
    let stream = paths
        .iter()
        .map(PathBuf::as_path)
        .filter(|path| path.starts_with("Keep") && *path != Path::new("Keep/a"));
    let mut calls = 0;
    let hits = fuzzy_filter_files_iter_by(stream, "a", 1, |path| {
        calls += 1;
        label(path)
    });
    assert_eq!(calls, 2);
    assert_eq!(hits[0].path, paths[3]);
    let never = paths.iter().map(PathBuf::as_path).inspect(|_| panic!("unexpected iteration"));
    assert!(fuzzy_filter_files_iter_by(never, "", 0, |_| unreachable!()).is_empty());
}

#[test]
#[ignore = "Run in release mode with --ignored --nocapture --test-threads=1"]
fn benchmark_quick_open_100() {
    use std::hint::black_box;
    use std::time::{Duration, Instant};
    fn time(f: impl FnOnce() -> Vec<FuzzyFileMatch>) -> Duration {
        let start = Instant::now();
        drop(black_box(f()));
        start.elapsed()
    }
    for count in [10_000, 100_000] {
        let paths = files(count);
        for query in ["", "rs", "main.rs", "язык"] {
            let before = || full_sort(black_box(&paths), query, 100, label);
            let after = || fuzzy_filter_files_by(black_box(&paths), query, 100, label);
            assert_eq!(before(), after());
            let mut original = [Duration::ZERO; 7];
            let mut bounded = original;
            for i in 0..original.len() {
                if i % 2 == 0 {
                    original[i] = time(before);
                    bounded[i] = time(after);
                } else {
                    bounded[i] = time(after);
                    original[i] = time(before);
                }
            }
            original.sort_unstable();
            bounded.sort_unstable();
            eprintln!(
                "{count} paths, {query:?}, median of 7: full sort {:?}, top 100 {:?}, {:.2}x",
                original[3],
                bounded[3],
                original[3].as_secs_f64() / bounded[3].as_secs_f64()
            );
        }
    }
}
