//! Status operators are whole words. Keep the remaining query as one
//! case-insensitive substring, including spaces, paths and parameter IDs.
use super::{Badge, Case, Status, TestId};

#[derive(Default)]
pub(super) struct Filter {
    text: String,
    include: Vec<Badge>,
    exclude: Vec<Badge>,
}

impl Filter {
    pub(super) fn parse(input: &str) -> Self {
        let input = input.to_lowercase();
        if !input.contains('@') {
            return Self { text: input, ..Self::default() };
        }
        let mut filter = Self::default();
        for chunk in input.split_inclusive(char::is_whitespace) {
            let word = chunk.trim_end();
            let token = word.trim_start_matches('\\');
            let (negative, name) = token.strip_prefix('!').map_or((false, token), |s| (true, s));
            let badge = match name {
                "@failed" => Badge::Result(Status::Failed),
                "@passed" => Badge::Result(Status::Passed),
                "@skipped" => Badge::Result(Status::Skipped),
                "@ready" => Badge::Result(Status::Ready),
                "@missing" => Badge::Result(Status::Missing),
                "@queued" => Badge::Queued,
                "@running" => Badge::Running,
                _ => {
                    filter.text.push_str(chunk);
                    continue;
                }
            };
            if word != token {
                // Escape only a recognized operator, never an ordinary path.
                filter.text.push_str(&chunk[1..]);
                continue;
            }
            let list = if negative { &mut filter.exclude } else { &mut filter.include };
            if !list.contains(&badge) {
                list.push(badge);
            }
        }
        if filter.by_status() {
            filter.text = filter.text.trim().to_owned();
        }
        filter
    }

    pub(super) fn by_status(&self) -> bool {
        !self.include.is_empty() || !self.exclude.is_empty()
    }

    pub(super) fn accepts(&self, badge: Badge) -> bool {
        (self.include.is_empty() || self.include.contains(&badge)) && !self.exclude.contains(&badge)
    }

    pub(super) fn matches(&self, id: &TestId, case: &Case, group: &str, suite: &[String]) -> bool {
        let text = &self.text;
        text.is_empty()
            || id.name.to_lowercase().contains(text)
            || group.to_lowercase().contains(text)
            || suite.join(" › ").to_lowercase().contains(text)
            || case.adapter_labels.as_ref().is_some_and(|labels| {
                labels.iter().any(|label| label.to_lowercase().contains(text))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_filter_operators_are_whole_words_and_can_be_escaped() {
        for (raw, expected) in [
            ("  Two   words  ", "  two   words  "),
            ("mail@failed X[@passed] !tag @unknown", "mail@failed x[@passed] !tag @unknown"),
            (r"C:\Tests\@failed", r"c:\tests\@failed"),
            (r"\@FAILED", "@failed"),
            (r"\!@skipped", "!@skipped"),
            (r"\\@passed", r"\@passed"),
            (r"\@unknown", r"\@unknown"),
        ] {
            let filter = Filter::parse(raw);
            assert_eq!(filter.text, expected, "{raw}");
            assert!(!filter.by_status());
        }
        let filter = Filter::parse(r"@passed  Тест \@failed case !@failed");
        assert_eq!(filter.text, "тест @failed case");
        assert!(filter.accepts(Badge::Result(Status::Passed)));
        assert!(!filter.accepts(Badge::Result(Status::Failed)));
        assert!(!Filter::parse("@failed !@failed").accepts(Badge::Result(Status::Failed)));
        assert!(Filter::parse("!@failed").accepts(Badge::Result(Status::Ready)));
        assert!(Filter::parse("@missing").accepts(Badge::Result(Status::Missing)));
        assert!(!Filter::parse("@ready").accepts(Badge::Result(Status::Missing)));
    }
}
