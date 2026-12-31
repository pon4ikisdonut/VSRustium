//! Match commands on their displayed title, qualified label and identifier.
//! Keep ranges out of the result list: only visible rows need UTF-8 offsets.
use super::{row, Action, Item, Source, VsrAppState};
use std::ops::Range;
use std::sync::LazyLock;
use vsr_core::{builtin_commands, CommandDescriptor};

const SWAP: &str = "Swap Editor Groups";

struct Builtin {
    command: CommandDescriptor,
    label: String,
    lower: String,
    id: String,
    title: usize,
}

// The palette is rebuilt on every frame, even when only the selection moved.
// Cache only immutable command metadata. Visibility and bindings stay live.
static BUILTINS: LazyLock<Vec<Builtin>> = LazyLock::new(|| {
    builtin_commands()
        .into_iter()
        .map(|command| {
            let label = command.label();
            let title = label.len() - command.title.len();
            let lower = label.to_lowercase();
            let id = command.id.as_str().to_lowercase();
            Builtin { command, label, lower, id, title }
        })
        .collect()
});

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Grade {
    Exact,
    LeadingWords,
    WholeWords,
    Prefix,
    WordPrefix,
    Words,
    Contains,
    Identifier,
    Fuzzy,
}

fn boundary(ch: Option<char>) -> bool {
    ch.is_none_or(|c| !c.is_alphanumeric())
}

fn without_ellipsis(text: &str) -> &str {
    text.strip_suffix("...").or_else(|| text.strip_suffix('…')).unwrap_or(text)
}

// Match ordered word prefixes across separators, e.g. "view fold" or "fold 3".
fn words(text: &str, query: &str, mut emit: impl FnMut(Range<usize>)) -> Option<usize> {
    let mut end = 0;
    let mut skipped = 0;
    for word in query.split_whitespace() {
        let start = text[end..]
            .match_indices(word)
            .map(|(i, _)| end + i)
            .find(|&at| boundary(text[..at].chars().next_back()))?;
        skipped += start - end;
        end = start + word.len();
        emit(start..end);
    }
    Some(skipped)
}

fn fuzzy(text: &str, query: &str, mut emit: impl FnMut(Range<usize>)) -> Option<usize> {
    let mut end = 0;
    let mut cost = 0;
    for c in query.chars() {
        let gap = text[end..].find(c)?;
        let start = end + gap;
        // Prefer adjacent letters and the beginnings of words.
        cost += gap + 3 * usize::from(gap != 0 && !boundary(text[..start].chars().next_back()));
        end = start + c.len_utf8();
        emit(start..end);
    }
    Some(cost)
}

// The second component breaks ties between gapped matches. The third is the
// position to highlight for contiguous hits, never a case-folded slice index
// into the original display string.
fn grade(text: &str, query: &str) -> Option<(Grade, usize, usize)> {
    // Both spellings of an ellipsis occupy three UTF-8 bytes. An omitted
    // ellipsis need not be highlighted when matching a pasted command name.
    if query.is_empty()
        || text == query
        || (text.len() >= query.len() && without_ellipsis(text) == without_ellipsis(query))
    {
        return Some((Grade::Exact, 0, 0));
    }
    let contiguous = text
        .match_indices(query)
        .map(|(start, _)| {
            let left = boundary(text[..start].chars().next_back());
            let right = boundary(text[start + query.len()..].chars().next());
            let grade = match (start == 0, left, right) {
                (true, _, true) => Grade::LeadingWords,
                (_, true, true) => Grade::WholeWords,
                (true, _, _) => Grade::Prefix,
                (_, true, _) => Grade::WordPrefix,
                _ => Grade::Contains,
            };
            (grade, 0, start)
        })
        .min();
    if contiguous.is_some() {
        return contiguous;
    }
    if query.contains(char::is_whitespace) {
        if let Some(cost) = words(text, query, |_| {}) {
            return Some((Grade::Words, cost, 0));
        }
    }
    fuzzy(text, query, |_| {}).map(|cost| (Grade::Fuzzy, cost, 0))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Field {
    Title,
    Label,
    Alias,
    Id,
}

fn best(
    label: &str,
    title: usize,
    id: &str,
    swap: bool,
    query: &str,
) -> Option<(Grade, usize, Field)> {
    if query.is_empty() {
        return Some((Grade::Exact, 0, Field::Label));
    }
    if id == query {
        return Some((Grade::Exact, 0, Field::Id));
    }
    let score = |text, field| grade(text, query).map(|(g, cost, _)| (g, cost, field));
    let mut result = score(&label[title..], Field::Title);
    // A qualified match can only improve on the title if it uses at least
    // the first query character in the category.
    if title > 0
        && !matches!(result, Some((Grade::Exact, ..)))
        && query.chars().next().is_some_and(|c| label[..title].contains(c))
    {
        result = result.into_iter().chain(score(label, Field::Label)).min();
    }
    if swap {
        result = result.into_iter().chain(score("swap editor groups", Field::Alias)).min();
    }
    if result.is_none_or(|(g, ..)| g == Grade::Fuzzy) && id.contains(query) {
        result = result.into_iter().chain(Some((Grade::Identifier, 0, Field::Id))).min();
    }
    result
}

fn lower_offset(label: &str, title: usize) -> usize {
    let prefix = &label[..title];
    if prefix.is_ascii() {
        title
    } else {
        prefix.to_lowercase().len()
    }
}

pub(super) fn items(state: &VsrAppState, filter: &str) -> Vec<Item> {
    let query = filter.to_lowercase();
    let mut ranked = Vec::new();
    let mut push = |mut item: Item, title, id: &str, (grade, cost, field)| {
        let deferred = matches!(item.action, Action::Activate { .. });
        let extension = !matches!(&item.action, Action::Command(name) if name == id);
        item.source = match field {
            Field::Title => Source::Command(title),
            Field::Label => Source::Command(0),
            Field::Id | Field::Alias => Source::CommandDetail,
        };
        // Manifest entries always require explicit activation and follow every
        // executable match. Built-ins win ties against a live extension, even
        // if it registers a built-in ID. Preserve an exact case-sensitive ID.
        let key = (deferred, grade, cost, extension, id != filter, field);
        ranked.push((key, item));
    };
    for builtin in BUILTINS.iter() {
        let cmd = &builtin.command;
        let id = cmd.id.as_str();
        let swap = vsr_core::command::editor_groups::is_move(id);
        if swap && (!state.split_editor || id != state.group_move_command()) {
            continue;
        }
        let title = builtin.title;
        let Some(score) =
            best(&builtin.lower, lower_offset(&builtin.label, title), &builtin.id, swap, &query)
        else {
            continue;
        };
        let mut item = Item::new(builtin.label.clone(), Action::Command(id.into()));
        item.icon = Some(row::command_icon(cmd.category));
        item.printed_keys = Some(cmd.keybinding_hint.unwrap_or_default());
        if score.2 == Field::Id {
            item.detail = id.into();
        } else if swap {
            item.detail = SWAP.into();
        }
        push(item, title, id, score);
    }
    let mut extension = |label: String, title: usize, id: &str, package: Option<&str>| {
        let score = if query.is_empty() {
            (Grade::Exact, 0, Field::Label)
        } else {
            let Some(score) = best(
                &label.to_lowercase(),
                lower_offset(&label, title),
                &id.to_lowercase(),
                false,
                &query,
            ) else {
                return;
            };
            score
        };
        let action = match package {
            Some(package) => Action::Activate { package: package.into(), command: id.into() },
            None => Action::Command(format!("vsrustium.host:{id}")),
        };
        let mut item = Item::new(label, action);
        item.icon = Some('\u{eae6}');
        item.detail = id.into();
        push(item, title, id, score);
    };
    for (id, name) in &state.host.commands {
        let label = match &state.host.owner {
            Some(owner) => format!("Extension {owner}: {name}"),
            None => format!("Extension: {name}"),
        };
        let title = label.len() - name.len();
        extension(label, title, id, None);
    }
    for offer in crate::host::offers(state) {
        let package = &offer.extension.id;
        let suffix = if without_ellipsis(offer.title) == offer.title { "…" } else { "" };
        let label = format!("Activate {package}: {}{suffix}", offer.title);
        let title = label.len() - offer.title.len() - suffix.len();
        extension(label, title, offer.id, Some(package));
    }
    ranked.sort_by(|(ka, a), (kb, b)| {
        ka.cmp(kb).then_with(|| a.label.cmp(&b.label)).then_with(|| a.detail.cmp(&b.detail))
    });
    ranked.into_iter().map(|(_, item)| item).collect()
}

// Reuse the same match policy on the winning field. A lowercase expansion such
// as İ -> i + combining dot must still highlight one original Unicode scalar.
pub(super) fn ranges(raw: &str, filter: &str, offset: usize) -> Vec<Range<usize>> {
    let text = raw.to_lowercase();
    let query = filter.to_lowercase();
    let mut hits = Vec::new();
    let Some((kind, _, start)) = grade(&text, &query) else { return hits };
    match kind {
        Grade::Words => {
            words(&text, &query, |r| hits.push(r));
        }
        Grade::Fuzzy => {
            fuzzy(&text, &query, |r| hits.push(r));
        }
        _ => hits.push(start..start + query.len()),
    }
    let mut original: Vec<Range<usize>> = Vec::new();
    let mut lower = 0;
    let mut ranges = hits.into_iter().peekable();
    for (i, c) in raw.char_indices() {
        let Some(range) = ranges.peek() else { break };
        lower += c.to_lowercase().map(char::len_utf8).sum::<usize>();
        if range.start < lower {
            let at = offset + i;
            if let Some(last) = original.last_mut().filter(|r| r.end == at) {
                last.end += c.len_utf8();
            } else {
                original.push(at..at + c.len_utf8());
            }
        }
        while ranges.next_if(|r| r.end <= lower).is_some() {}
    }
    original
}
