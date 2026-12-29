//! DAP references form a graph. Restrict both recursion and the total work
//! across all scopes, even when many branches share the same children.
use std::collections::HashMap;
use vsr_lsp::{DapScope, DapVariable};

const MAX_ROWS: usize = 512;
const MAX_DEPTH: usize = 12;

fn preview(text: &str) -> std::borrow::Cow<'_, str> {
    const BYTES: usize = 1024;
    if text.len() <= BYTES {
        return text.into();
    }
    format!("{}…", &text[..vsr_syntax::floor_char_boundary(text, BYTES)]).into()
}

struct Tree<'a, F> {
    variables: &'a HashMap<i64, Vec<DapVariable>>,
    ancestors: Vec<i64>,
    remaining: usize,
    render: F,
}

impl<F: FnMut(usize, &str, Option<i64>) -> bool> Tree<'_, F> {
    fn row(&mut self, name: &str, value: Option<&str>, reference: i64) -> Option<()> {
        self.remaining = self.remaining.checked_sub(1)?;
        let mut text = preview(name).into_owned();
        if let Some(value) = value {
            text.push_str(" = ");
            text.push_str(&preview(value));
        }
        let depth = self.ancestors.len();
        let branch = if reference <= 0 {
            None
        } else if self.ancestors.contains(&reference) {
            text.push_str(" (cycle)");
            None
        } else if depth == MAX_DEPTH {
            text.push_str(" (depth limit)");
            None
        } else {
            Some(reference)
        };
        if (self.render)(depth, &text, branch) && branch.is_some() {
            if let Some(children) = self.variables.get(&reference) {
                self.ancestors.push(reference);
                for child in children {
                    self.row(&child.name, Some(&child.value), child.variables_reference)?;
                }
                self.ancestors.pop();
            }
        }
        Some(())
    }
}

pub(super) fn walk(
    scopes: &[DapScope],
    variables: &HashMap<i64, Vec<DapVariable>>,
    render: impl FnMut(usize, &str, Option<i64>) -> bool,
) -> bool {
    let mut tree = Tree { variables, ancestors: Vec::new(), remaining: MAX_ROWS, render };
    scopes.iter().all(|scope| tree.row(&scope.name, None, scope.variables_reference).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> DapScope {
        DapScope { name: "locals".into(), variables_reference: 1, expensive: false }
    }

    fn child(reference: i64) -> DapVariable {
        DapVariable {
            name: "child".into(),
            value: "object".into(),
            variables_reference: reference,
            kind: None,
        }
    }

    #[test]
    fn cycles_are_leaves_but_shared_references_can_expand_in_both_branches() {
        let vars = HashMap::from([(1, vec![child(1), child(2), child(2)]), (2, vec![child(1)])]);
        let mut rows = Vec::new();
        assert!(walk(&[scope()], &vars, |depth, text, reference| {
            assert_eq!(text.ends_with("(cycle)"), reference.is_none());
            rows.push((depth, reference));
            true
        }));
        assert_eq!(
            rows,
            [(0, Some(1)), (1, None), (1, Some(2)), (2, None), (1, Some(2)), (2, None)]
        );
    }

    #[test]
    fn one_frame_budget_bounds_both_fanout_and_many_scopes() {
        let vars = (1..15).map(|i| (i, vec![child(i + 1); 5])).collect();
        for expand in [false, true] {
            let mut count = 0;
            assert!(!walk(&vec![scope(); MAX_ROWS + 1], &vars, |depth, _, _| {
                assert!(depth <= MAX_DEPTH);
                count += 1;
                expand
            }));
            assert_eq!(count, MAX_ROWS);
        }
        assert!(preview(&"界".repeat(1000)).ends_with('…'));
    }
}
