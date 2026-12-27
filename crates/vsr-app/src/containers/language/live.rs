//! Runs only inside the disposable Docker integration. The fixture is installed
//! under a built-in server command in that container, never in the host PATH.
use super::{Config, Launch, Route, VsrAppState};
use crate::state::{EditorTab, TabContent};
use anyhow::{ensure, Context, Result};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};
use vsr_core::{AppPaths, DocumentId, LanguageId, LspServerState, Position};
use vsr_editor::EditorDocument;
use vsr_lsp::{path_to_file_uri, LspStatus};

pub(in crate::containers) const SERVER: &str = r#"#!/bin/sh
set -eu
export LC_ALL=C
test -f /.dockerenv
test "$PWD" = /workspace
test "$1" = --stdio
uri='file:///workspace/%D0%AF%20%D1%84.py'
range='{"start":{"line":0,"character":2},"end":{"line":0,"character":3}}'
opened=no
send() {
    printf 'Content-Length: %s\r\n\r\n%s' "${#1}" "$1"
}
reply() {
    send '{"jsonrpc":"2.0","id":'"$id"',"result":'"$1"'}'
}
has() {
    case "$body" in *"$1"*) return 0 ;; *) return 1 ;; esac
}
while IFS= read -r header; do
    length=$(printf '%s' "$header" | tr -cd '0-9')
    while IFS= read -r line; do
        test "${#line}" -gt 1 || break
    done
    body=$(dd bs=1 count="$length" 2>/dev/null)
    id=$(printf '%s' "$body" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
    case "$body" in
        *'"method":"initialize"'*)
            has '"processId":null'
            has '"rootUri":"file:///workspace"'
            has '"workspaceFolders":['
            has '"uri":"file:///workspace"'
            reply '{"capabilities":{"textDocumentSync":1,"definitionProvider":true}}' ;;
        *'"method":"textDocument/didOpen"'*)
            has "$uri"
            has '"text":"unsaved"'
            has '"languageId":"python"'
            test "$(cat 'Я ф.py')" = 'on disk'
            opened=yes ;;
        *'"method":"textDocument/didChange"'*)
            test "$opened" = yes
            has "$uri"
            has '"text":"😀x"'
            has '"version":3'
            send '{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///etc/passwd","diagnostics":[]}}'
            send '{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"'"$uri"'","diagnostics":[{"range":'"$range"',"severity":2,"message":"container change"}]}}' ;;
        *'"method":"textDocument/definition"'*)
            has "$uri"
            reply '{"uri":"'"$uri"'","range":'"$range"'}' ;;
        *'"method":"textDocument/references"'*)
            reply '[{"uri":"file:///workspace/%2e%2e/foreign","range":'"$range"'}]' ;;
        *'"method":"shutdown"'*) reply null ;;
        *'"method":"exit"'*) exit 0 ;;
    esac
done
"#;

fn wait(state: &mut VsrAppState, ready: impl Fn(&VsrAppState) -> bool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        state.drain_async_messages();
        if ready(state) {
            return Ok(());
        }
        let status = state.lsp_states.get(&LanguageId::Python);
        ensure!(
            !matches!(status, Some(LspServerState::Failed { .. })) && Instant::now() < deadline,
            "Container LSP did not reach expected state: {status:?}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

pub(in crate::containers) fn check(route: Route) -> Result<Launch> {
    let temp = tempfile::tempdir()?;
    let base = temp.path();
    let paths =
        AppPaths::from_root_dirs(base.join("config"), base.join("data"), base.join("cache"));
    let mut state =
        VsrAppState::new_with_paths(Some(route.root.clone()), crate::LogBuffer::default(), paths)?;
    let config = Config::read(&route.root, false)?.context("Missing fixture config")?;
    let file = route.root.join("Я ф.py");
    fs::write(&file, "on disk")?;
    let lang = LanguageId::Python;
    // Avoid ordinary local auto-discovery even if the host already has Pyright.
    let mut doc = EditorDocument::from_text(DocumentId(901), Some(file.clone()), lang, "on disk");
    doc.replace_all_text("unsaved");
    state.lsp_host.open_document(&mut doc);
    state.tabs.push(EditorTab { id: 901, content: TabContent::Editor(Box::new(doc)) });
    state.active_tab = Some(901);
    state.container_shell = Some(route.clone());
    let plan = Launch::review(&state, &route.root, &config, Some(&route.id))
        .map_err(anyhow::Error::msg)?;
    ensure!(state.lsp_host.client(lang).is_none());
    state.start_container_language(plan.clone()).map_err(anyhow::Error::msg)?;
    wait(&mut state, |app| app.lsp_host.client(lang).is_some())?;
    let client = state.lsp_host.client(lang).context("Missing container client")?;
    let doc = state.active_doc_mut().context("Missing fixture editor")?;
    ensure!(!doc.has_journal(), "The opening snapshot was not acknowledged");
    doc.replace_all_text("😀x");
    let version = i32::try_from(doc.version)?;
    let text = doc.buffer.text();
    state.lsp_host.did_change(&file, lang, version, text);
    wait(&mut state, |app| app.active_doc().is_some_and(|doc| !doc.diagnostics.is_empty()))?;
    let diagnostic = &state.active_doc().context("Missing source")?.diagnostics[0];
    ensure!(
        diagnostic.message == "container change"
            && diagnostic.range.start == Position::new(0, 1)
            && diagnostic.range.end == Position::new(0, 2),
        "Diagnostic did not map UTF-16: {diagnostic:?}"
    );
    ensure!(!state.workspace_diagnostics.contains_key(Path::new("/etc/passwd")));
    let uri = path_to_file_uri(&file);
    let locations = state.runtime.block_on(client.goto_definition(&uri, Position::zero()))?;
    ensure!(locations.len() == 1 && locations[0].uri == uri);
    ensure!(state.runtime.block_on(client.references(&uri, Position::zero(), true)).is_err());
    ensure!(fs::read_to_string(&file)? == "on disk");
    state.stop_container_language();
    state.lsp_host.ensure_started(lang);
    wait(&mut state, |_| client.status() == LspStatus::Stopped)?;
    ensure!(state.lsp_host.client(lang).is_none());
    Ok(plan)
}
