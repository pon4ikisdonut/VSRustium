//! Manual, warm-cache benchmark. Run with:
//! cargo run --locked --release -p vsr-app --example workbench_bench
//! Emits JSON only after all checks pass. No window, network or existing project is required.
//! Times are synchronous core operations, excluding fixture construction, checks and rendering.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use vsr_app::{LogBuffer, VsrAppState};
use vsr_core::{DocumentId, LanguageId, Position};
use vsr_editor::{
    Cursor, EditGroup, EditOp, EditorDocument, EncodingInfo, FindEngine, FindOptions, TextBuffer,
    UndoHistory,
};
use vsr_workspace::{fuzzy_filter_files, index_workspace_files, search_workspace, SearchOptions};

const FILES: usize = 1024;
const FILE_BYTES: usize = 4096;
const ROUNDS: usize = 21;
const MATCH: &str = "vsrustium_search_token";
const PREFIX: &str = "Ж🌍e\u{301} ";

fn main() -> Result<()> {
    // Set the profile on a child *before* AppPaths::discover. Never change the caller's
    // environment or let a benchmark touch an existing session, history or extension directory.
    if env::args_os().nth(1).as_deref() == Some("--worker".as_ref()) {
        let profile = PathBuf::from(env::var_os("VSRUSTIUM_USER_DATA_DIR").context("No profile")?);
        ensure!(
            profile.is_absolute() && !profile.try_exists()?,
            "Expected a new benchmark profile"
        );
        let fixture = tempfile::tempdir()?;
        let results = run(fixture.path())?;
        fixture.close()?;
        println!("{}", serde_json::to_string_pretty(&results)?);
        return Ok(());
    }
    ensure!(env::args_os().len() == 1, "This example takes no arguments");
    let scratch = tempfile::tempdir()?;
    let status = Command::new(env::current_exe()?)
        .arg("--worker")
        .env("VSRUSTIUM_USER_DATA_DIR", scratch.path().canonicalize()?.join("profile"))
        .current_dir(scratch.path())
        .status()?;
    ensure!(status.success(), "Benchmark failed ({status})");
    scratch.close()?;
    Ok(())
}

fn run(root: &Path) -> Result<Value> {
    let workspace = root.join("workspace");
    let mut files = Vec::with_capacity(FILES);
    for id in 0..FILES {
        let dir = workspace.join(format!("src_{:02}", id / 16));
        if id % 16 == 0 {
            fs::create_dir_all(&dir)?;
        }
        let path = dir.join(format!("file_{id:04}.txt"));
        let mut body = format!("source {id}\r\n");
        if id % 8 == 0 {
            body.push_str(&format!("{PREFIX}{MATCH} {MATCH}\r\n"));
        }
        body.push_str(&"const value = '雪';\r\n".repeat(160));
        body.extend(std::iter::repeat_n(' ', FILE_BYTES - body.len()));
        fs::write(&path, body)?;
        files.push(path);
    }
    for ignored in ["target", "node_modules", ".git"] {
        fs::create_dir(workspace.join(ignored))?;
        fs::write(workspace.join(ignored).join("ignore.txt"), MATCH)?;
    }

    let index = sample(ROUNDS, || {
        let start = Instant::now();
        let paths = index_workspace_files(&workspace, &[], FILES + 4, None)?;
        let elapsed = start.elapsed();
        ensure!(paths == files, "Index mismatch. Check ignore rules in the temp directory.");
        Ok(elapsed)
    })?;
    let quick_open = sample(ROUNDS, || {
        let start = Instant::now();
        let found = fuzzy_filter_files(&files, &workspace, "file_0512", 20);
        let elapsed = start.elapsed();
        ensure!(found.first().is_some_and(|m| m.path == files[512]), "Quick Open mismatch");
        Ok(elapsed)
    })?;
    let options = SearchOptions::literal(MATCH);
    let search = sample(ROUNDS, || {
        let start = Instant::now();
        let result = search_workspace(&workspace, &options)?;
        let elapsed = start.elapsed();
        ensure!(!result.truncated && !result.cancelled);
        ensure!(result.files_searched == FILES && result.results.len() == FILES / 8);
        for (hit, path) in result.results.iter().zip(files.iter().step_by(8)) {
            ensure!(&hit.path == path && hit.line == 2 && hit.column == PREFIX.chars().count() + 1);
            ensure!(hit.match_count == 2 && hit.match_ranges.len() == 2);
            for &(start, end) in &hit.match_ranges {
                ensure!(hit.line_text.get(start..end) == Some(MATCH));
            }
        }
        Ok(elapsed)
    })?;

    let mut line = "Пример 🌍 e\u{301} 雪 ".to_owned();
    line.extend(std::iter::repeat_n('a', 126 - line.len()));
    line.push_str("\r\n");
    let data = format!("\u{feff}{}", line.repeat(65536));
    let path = root.join("large UTF-8 雪.txt");
    fs::write(&path, data.as_bytes())?;
    let mut app = VsrAppState::new(None, LogBuffer::default())?;
    let open = sample(ROUNDS, || {
        let start = Instant::now();
        let tab = app.open_file(&path).context("Failed to open fixture")?;
        let elapsed = start.elapsed();
        let doc = app.active_doc().context("No active document")?;
        ensure!(doc.encoding == EncodingInfo::Utf8Bom && doc.malformed_utf8_count == 0);
        ensure!(doc.buffer.len_lines() == 65537 && doc.to_save_bytes() == data.as_bytes());
        app.close_tab(tab);
        ensure!(app.active_doc().is_none());
        Ok(elapsed)
    })?;

    Ok(json!({
        "schema": 1,
        "package_version": env!("CARGO_PKG_VERSION"),
        "os": env::consts::OS,
        "arch": env::consts::ARCH,
        "debug_assertions": cfg!(debug_assertions),
        "available_parallelism": std::thread::available_parallelism()?.get(),
        "rayon_threads_override": env::var("RAYON_NUM_THREADS").ok().and_then(|s| s.parse::<usize>().ok()),
        "timing": "Warm filesystem cache, one discarded run, nearest-rank percentiles. No rendering.",
        "workspace": {
            "files": FILES, "bytes": FILES * FILE_BYTES, "ignored_files": 3,
            "matching_lines": FILES / 8, "occurrences": FILES / 4,
            "index": index, "quick_open_filter": quick_open, "literal_search": search,
        },
        "open_file": {"bytes": data.len(), "encoding": "UTF-8 BOM, CRLF", "timing": open},
        "typing_history": [typing_history(2048)?, typing_history(8192)?],
        "editor_find": editor_find()?,
        "insert_text": {
            "ascii": typing(&"abcdefgh".repeat(8), 4096)?,
            "unicode": typing(&"🌍e\u{301}Ж".repeat(16), 4096)?,
            "long_unicode": typing(&"🌍e\u{301}Ж".repeat(8192), 8)?,
        },
    }))
}

// Compare the complete eager result list and the widget's index over the same
// warm buffer. Timers exclude verification, result destruction and rendering.
fn editor_find() -> Result<Value> {
    let count = 32_768;
    let buffer = TextBuffer::from_text(&"aЖ\r\n".repeat(count));
    let options = FindOptions { query: "Ж".into(), case_sensitive: true, ..Default::default() };
    let mut list_bytes = 0;
    let eager = sample(ROUNDS, || {
        let now = Instant::now();
        let list = FindEngine::find_all(&buffer, &options)?;
        let elapsed = now.elapsed();
        ensure!(list.len() == count);
        list_bytes = list.capacity() * std::mem::size_of::<vsr_editor::FindMatch>();
        Ok(elapsed)
    })?;
    let mut index_bytes = 0;
    let indexed = sample(ROUNDS, || {
        let now = Instant::now();
        let index = FindEngine::index(&buffer, &options)?;
        let elapsed = now.elapsed();
        ensure!(index.len() == count);
        ensure!(
            index.get(&buffer, count - 1).context("missing last match")?.range.start
                == Position::new(count - 1, 1)
        );
        index_bytes = index.allocated_bytes();
        Ok(elapsed)
    })?;
    Ok(
        json!({"buffer_bytes":buffer.len_bytes(),"hits":count,"list":eager,"list_heap_bytes":list_bytes,"index":indexed,"index_heap_bytes":index_bytes}),
    )
}

// Measure grouping separately from the rope and rendering. The synthetic
// 50 ms interval controls the undo window, not the wall-clock duration.
fn typing_history(keys: usize) -> Result<Value> {
    let stats = sample(ROUNDS, || {
        let mut history = UndoHistory::default();
        let start = Instant::now();
        for i in 0..keys {
            history.push(
                vec![EditOp::insert(i, "Ж")],
                vec![Cursor::collapsed(i)],
                vec![Cursor::collapsed(i + 1)],
                EditGroup::Typing,
                start + Duration::from_millis(i as u64 * 50),
            );
        }
        let elapsed = start.elapsed();
        ensure!(history.current_revision() == keys as u64 && history.undo_len() == 1);
        Ok(elapsed)
    })?;
    Ok(json!({"keys": keys, "undo_steps": 1, "timing": stats}))
}

fn typing(line: &str, lines: usize) -> Result<Value> {
    let text = format!("{line}\n").repeat(lines);
    let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, &text);
    let width = line.chars().count();
    let pos = Position::new(lines / 2, width / 2);
    doc.set_cursor_position(pos);
    let at = doc.primary_cursor().head;
    let stats = sample(501, || {
        let start = Instant::now();
        doc.insert_text("x");
        let elapsed = start.elapsed();
        ensure!(doc.primary_cursor().head == at + 1 && doc.buffer.char_at(at) == Some('x'));
        doc.backspace();
        ensure!(doc.cursor_position() == pos && doc.take_journal().len() == 2);
        ensure!(doc.take_pending_syntax_edits().len() == 2);
        Ok(elapsed)
    })?;
    ensure!(doc.buffer.text() == text);
    Ok(json!({"line_scalars":width, "lines":lines, "bytes":text.len(), "timing":stats}))
}

fn sample(n: usize, mut once: impl FnMut() -> Result<Duration>) -> Result<Value> {
    once()?;
    let mut times = Vec::with_capacity(n);
    for _ in 0..n {
        times.push(once()?);
    }
    times.sort_unstable();
    let micros = |rank: usize| times[(n * rank).div_ceil(100) - 1].as_nanos() as f64 / 1000.0;
    Ok(json!({"samples":n, "median_us":micros(50), "p95_us":micros(95)}))
}
