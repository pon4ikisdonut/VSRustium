//! Resolve highlights for painted rows only. A path is scored in directory/name
//! order, but the result row presents the name first.
use super::{commands, matches, Item};
use std::{borrow::Cow, ops::Range};

pub(super) enum Source {
    Label,
    Detail,
    Command(usize),
    CommandDetail,
    RootName(usize),
    RootPath,
    OpenPath,
    Indexed,
}

pub(super) struct Hits<'a> {
    pub label: Vec<Range<usize>>,
    pub detail: Vec<Range<usize>>,
    pub directory: Cow<'a, str>,
}

pub(super) fn for_row<'a>(item: &'a Item, filter: &str) -> Hits<'a> {
    let mut hits =
        Hits { label: Vec::new(), detail: Vec::new(), directory: Cow::Borrowed(&item.detail) };
    if filter.is_empty() {
        return hits;
    }
    match item.source {
        Source::Label => hits.label = matches(&item.label, filter).unwrap_or_default(),
        Source::Detail => hits.detail = matches(&item.detail, filter).unwrap_or_default(),
        Source::Command(offset) => {
            hits.label = commands::ranges(&item.label[offset..], filter, offset)
        }
        Source::CommandDetail => hits.detail = commands::ranges(&item.detail, filter, 0),
        Source::RootName(prefix) => {
            hits.label = matches(&item.label[prefix..], filter).unwrap_or_default();
            for range in &mut hits.label {
                *range = range.start + prefix..range.end + prefix;
            }
        }
        Source::RootPath => {
            // Normalizing a slash does not change its UTF-8 width.
            hits.detail =
                matches(&item.detail.replace('\\', "/"), &filter.to_lowercase().replace('\\', "/"))
                    .unwrap_or_default();
        }
        Source::OpenPath | Source::Indexed => {
            let path = if item.detail.is_empty() {
                Cow::Borrowed(item.label.as_str())
            } else {
                Cow::Owned(format!("{}/{}", item.detail, item.label))
            };
            let query = filter.replace('\\', "/");
            let ranges = match item.source {
                Source::Indexed => vsr_workspace::search::fuzzy_file_ranges(&path, &query),
                _ => matches(&path, &query),
            };
            let boundary = path.len() - item.label.len();
            for range in ranges.unwrap_or_default() {
                if range.start < boundary {
                    let end = range.end.min(boundary);
                    if end == boundary {
                        hits.directory.to_mut().push('/');
                    }
                    hits.detail.push(range.start..end);
                }
                if range.end > boundary {
                    hits.label.push(range.start.saturating_sub(boundary)..range.end - boundary);
                }
            }
        }
    }
    hits
}
