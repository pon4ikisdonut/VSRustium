//! Fail closed on incomplete output. Unknown records, warnings and lossy names
//! must never turn a failed check into a clean working tree.
use crate::ui::review::text;

pub(super) const MAX_BYTES: u64 = 512 * 1024;
const MAX_RECORDS: usize = 2000;
const INVALID: &str = "Invalid or incomplete Git status. Expected UTF-8 porcelain v2.";

#[derive(Default, Debug)]
pub(super) struct Snapshot {
    pub(super) head: String,
    pub(super) staged: Vec<String>,
    pub(super) worktree: Vec<String>,
    pub(super) conflicts: Vec<String>,
    pub(super) untracked: Vec<String>,
}

fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|c| c.is_ascii_hexdigit())
}

fn name(value: &str) -> Result<String, String> {
    if value.is_empty() || value.len() > 4096 {
        return Err(INVALID.into());
    }
    Ok(text(value).into_owned())
}

fn tracked(line: &str, result: &mut Snapshot) -> Result<(), String> {
    let conflict = line.starts_with("u ");
    let mut fields = line.splitn(if conflict { 11 } else { 9 }, ' ');
    let mut next = || fields.next().ok_or(INVALID);
    next()?;
    let xy = next()?;
    let [x, y] = xy.as_bytes() else { return Err(INVALID.into()) };
    let sub = next()?;
    let mut gitlink = matches!(sub.as_bytes(), [b'S', b'C' | b'.', b'M' | b'.', b'U' | b'.']);
    if sub != "N..." && !gitlink {
        return Err(INVALID.into());
    }
    for _ in 0..if conflict { 4 } else { 3 } {
        let mode = next()?;
        gitlink |= mode == "160000";
        if mode.len() != 6 || !mode.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            return Err(INVALID.into());
        }
    }
    for _ in 0..if conflict { 3 } else { 2 } {
        if !oid(next()?) {
            return Err(INVALID.into());
        }
    }
    let path = name(next()?)?;
    if conflict {
        if !matches!(xy, "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU") {
            return Err(INVALID.into());
        }
        if !gitlink {
            result.conflicts.push(format!("{xy}  {path}"));
        }
    } else {
        if xy == ".." || !xy.bytes().all(|b| b".MTAD".contains(&b)) {
            return Err(INVALID.into());
        }
        if !gitlink && *x != b'.' {
            result.staged.push(format!("{}  {path}", char::from(*x)));
        }
        if !gitlink && *y != b'.' {
            result.worktree.push(format!("{}  {path}", char::from(*y)));
        }
    }
    Ok(())
}

pub(super) fn parse(bytes: &[u8]) -> Result<Snapshot, String> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Git status exceeds 512 KiB.".into());
    }
    let raw = std::str::from_utf8(bytes).map_err(|_| INVALID)?.strip_suffix('\0').ok_or(INVALID)?;
    let mut result = Snapshot::default();
    let mut head = None;
    let mut commit = None;
    for (i, line) in raw.split('\0').enumerate() {
        if i >= MAX_RECORDS {
            return Err("Git status exceeds 2,000 records.".into());
        }
        if let Some(value) = line.strip_prefix("# branch.oid ") {
            if commit.is_some() {
                return Err(INVALID.into());
            }
            commit = Some(if value == "(initial)" {
                "no commits"
            } else if oid(value) {
                &value[..12]
            } else {
                return Err(INVALID.into());
            });
        } else if let Some(value) = line.strip_prefix("# branch.head ") {
            if head.is_some() || value.contains(' ') || value == "(unknown)" {
                return Err(INVALID.into());
            }
            head = Some(name(value)?);
        } else if line.starts_with("# branch.upstream ") || line.starts_with("# branch.ab ") {
            continue;
        } else if let Some(path) = line.strip_prefix("? ") {
            result.untracked.push(name(path)?);
        } else if line.starts_with("1 ") || line.starts_with("u ") {
            tracked(line, &mut result)?;
        } else {
            return Err(INVALID.into());
        }
    }
    result.head = format!("{} · {}", head.ok_or(INVALID)?, commit.ok_or(INVALID)?);
    Ok(result)
}
