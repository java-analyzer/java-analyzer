mod code_actions;
mod convert;
mod handlers;
mod state;
#[cfg(test)]
mod tests;

use std::{
    any::Any,
    panic::{AssertUnwindSafe, catch_unwind},
    thread::{self, JoinHandle},
    time::Instant,
};

use ide::Cancelled;
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::{
    InitializeParams, PublishDiagnosticsParams,
    notification::{
        DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, DidRenameFiles,
        Notification as _, PublishDiagnostics,
    },
    request::{
        CodeActionRequest, Completion, DocumentHighlightRequest, DocumentSymbolRequest,
        GotoDefinition, GotoImplementation, GotoTypeDefinition, HoverRequest, PrepareRenameRequest,
        References, Rename, Request as _, ResolveCompletionItem, TypeHierarchyPrepare,
        TypeHierarchySubtypes, TypeHierarchySupertypes, WorkspaceSymbolRequest,
    },
};

use crate::{
    convert::uri_to_path,
    workspace_config::{WorkspaceProbe, probe_workspace},
};

use self::{
    convert::capabilities_json,
    state::{GlobalStateSnapshot, supports_rename_resource_op},
};

pub use self::{
    convert::capabilities,
    state::{CompletionClientCaps, GlobalState},
};

pub(super) enum HandlerError {
    Cancelled,
    RequestFailed(String),
}

impl From<Cancelled> for HandlerError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

/// Maximum number of concurrent read-only LSP request worker threads.
const MAX_INFLIGHT_WORKERS: usize = 16;

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic")
}

fn prune_finished_workers(workers: &mut Vec<JoinHandle<()>>) {
    let mut i = 0;
    while i < workers.len() {
        if workers[i].is_finished() {
            let handle = workers.swap_remove(i);
            let _ = handle.join();
        } else {
            i += 1;
        }
    }
}

fn join_all_workers(workers: &mut Vec<JoinHandle<()>>) {
    for handle in workers.drain(..) {
        let _ = handle.join();
    }
}

fn finish_pending_probe(
    pending_probe: &mut Option<(JoinHandle<WorkspaceProbe>, Instant)>,
    state: &mut GlobalState,
) {
    if let Some((handle, started)) = pending_probe.take() {
        match handle.join() {
            Ok(probe) => {
                let elapsed_ms = started.elapsed().as_millis();
                state.apply_workspace_probe(probe);
                tracing::info!(elapsed_ms, "workspace probe applied");
            }
            Err(payload) => {
                let msg = panic_message(&*payload);
                tracing::error!(panic = %msg, "panic while probing workspace");
            }
        }
    }
}

fn notification_needs_workspace(method: &str) -> bool {
    matches!(
        method,
        DidOpenTextDocument::METHOD
            | DidChangeTextDocument::METHOD
            | DidCloseTextDocument::METHOD
            | DidRenameFiles::METHOD
    )
}

/// Starts the LSP server over stdio, initializing stderr tracing.
pub fn run_stdio() -> anyhow::Result<()> {
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(env_filter)
        .with_ansi(false)
        .try_init();
    let change_id = env!("JAVA_ANALYZER_CHANGE_ID");
    if change_id.is_empty() {
        tracing::info!(
            version = env!("CARGO_PKG_VERSION"),
            commit = env!("JAVA_ANALYZER_COMMIT"),
            target = env!("JAVA_ANALYZER_TARGET"),
            profile = env!("JAVA_ANALYZER_PROFILE"),
            pid = std::process::id(),
            "starting java-analyzer LSP server"
        );
    } else {
        tracing::info!(
            version = env!("CARGO_PKG_VERSION"),
            commit = env!("JAVA_ANALYZER_COMMIT"),
            change_id,
            target = env!("JAVA_ANALYZER_TARGET"),
            profile = env!("JAVA_ANALYZER_PROFILE"),
            pid = std::process::id(),
            "starting java-analyzer LSP server"
        );
    }
    let (connection, io_threads) = Connection::stdio();
    run(connection)?;
    io_threads.join()?;
    tracing::info!("java-analyzer LSP server shut down");
    Ok(())
}

/// Runs the server main loop until the client requests shutdown/exit.
pub fn run(connection: Connection) -> anyhow::Result<()> {
    let init_params_val = connection.initialize(capabilities_json()?)?;

    let mut state = GlobalState::new();
    let mut pending_probe: Option<(JoinHandle<WorkspaceProbe>, Instant)> = None;
    match serde_json::from_value::<InitializeParams>(init_params_val) {
        Ok(init_params) => {
            let client_name = init_params
                .client_info
                .as_ref()
                .map_or("unknown", |c| c.name.as_str());
            let client_version = init_params
                .client_info
                .as_ref()
                .and_then(|c| c.version.as_deref())
                .unwrap_or("unknown");
            state.set_completion_caps(CompletionClientCaps::from_initialize_params(&init_params));
            state.set_supports_rename_resource_op(supports_rename_resource_op(&init_params));
            #[allow(deprecated)]
            let workspace_url = init_params
                .workspace_folders
                .as_ref()
                .and_then(|folders| folders.first())
                .map(|f| &f.uri)
                .or(init_params.root_uri.as_ref());
            if let Some(uri) = workspace_url
                && let Some(dir) = uri_to_path(uri)
            {
                tracing::info!(
                    client = %client_name,
                    client_version = %client_version,
                    workspace = %dir.display(),
                    "initialized LSP session; probing workspace"
                );
                let started = Instant::now();
                pending_probe = Some((thread::spawn(move || probe_workspace(&dir)), started));
            } else {
                tracing::info!(
                    client = %client_name,
                    client_version = %client_version,
                    "initialized LSP session (no workspace folder)"
                );
            }
        }
        Err(err) => {
            tracing::warn!(%err, "failed to parse InitializeParams");
        }
    }

    let mut workers: Vec<JoinHandle<()>> = Vec::new();

    for msg in &connection.receiver {
        prune_finished_workers(&mut workers);
        if pending_probe
            .as_ref()
            .is_some_and(|(handle, _)| handle.is_finished())
        {
            finish_pending_probe(&mut pending_probe, &mut state);
        }

        match msg {
            Message::Request(req) => {
                if connection.handle_shutdown(&req)? {
                    join_all_workers(&mut workers);
                    if let Some((handle, _)) = pending_probe.take() {
                        let _ = handle.join();
                    }
                    return Ok(());
                }
                finish_pending_probe(&mut pending_probe, &mut state);
                dispatch_request(&state, &connection, &mut workers, req)?;
            }
            Message::Notification(not) => {
                if notification_needs_workspace(&not.method) {
                    finish_pending_probe(&mut pending_probe, &mut state);
                }
                let method = not.method.clone();
                match catch_unwind(AssertUnwindSafe(|| handle_notification(&mut state, not))) {
                    Ok(Ok(outgoing_list)) => {
                        for outgoing in outgoing_list {
                            connection.sender.send(Message::Notification(outgoing))?;
                        }
                    }
                    Ok(Err(err)) => {
                        tracing::error!(method = %method, %err, "error while handling LSP notification");
                    }
                    Err(payload) => {
                        let msg = panic_message(&*payload);
                        tracing::error!(method = %method, panic = %msg, "panic while handling LSP notification");
                    }
                }
            }
            Message::Response(_) => {}
        }
    }

    join_all_workers(&mut workers);
    if let Some((handle, _)) = pending_probe.take() {
        let _ = handle.join();
    }
    Ok(())
}

fn spawn_request_worker<F, S>(
    workers: &mut Vec<JoinHandle<()>>,
    id: RequestId,
    method: &'static str,
    work: F,
    send: S,
) where
    F: FnOnce() -> Result<serde_json::Result<serde_json::Value>, HandlerError> + Send + 'static,
    S: FnOnce(Response) + Send + 'static,
{
    prune_finished_workers(workers);
    if workers.len() >= MAX_INFLIGHT_WORKERS {
        let oldest = workers.remove(0);
        let _ = oldest.join();
    }
    let handle = thread::spawn(move || {
        let response = match catch_unwind(AssertUnwindSafe(work)) {
            Ok(Ok(Ok(value))) => Response::new_ok(id, value),
            Ok(Ok(Err(err))) => {
                tracing::error!(method = %method, %err, "failed to serialize LSP response");
                Response::new_err(
                    id,
                    ErrorCode::InternalError as i32,
                    format!("failed to serialize {method} response: {err}"),
                )
            }
            Ok(Err(HandlerError::Cancelled)) => Response::new_err(
                id,
                ErrorCode::ContentModified as i32,
                "content modified".to_string(),
            ),
            Ok(Err(HandlerError::RequestFailed(msg))) => {
                Response::new_err(id, ErrorCode::RequestFailed as i32, msg)
            }
            Err(payload) => {
                let msg = panic_message(&*payload);
                tracing::error!(method = %method, panic = %msg, "panic while handling LSP request");
                Response::new_err(
                    id,
                    ErrorCode::InternalError as i32,
                    format!("internal error handling {method}: {msg}"),
                )
            }
        };
        send(response);
    });
    workers.push(handle);
}

fn dispatch_snapshot_request<R, F, E>(
    state: &GlobalState,
    connection: &Connection,
    workers: &mut Vec<JoinHandle<()>>,
    req: Request,
    handler: F,
) -> anyhow::Result<()>
where
    R: lsp_types::request::Request,
    R::Params: Send + 'static,
    R::Result: serde::Serialize,
    E: Into<HandlerError>,
    F: FnOnce(GlobalStateSnapshot, R::Params) -> Result<R::Result, E> + Send + 'static,
{
    match cast_request::<R>(req) {
        Ok((id, params)) => {
            let snap = state.snapshot();
            let sender = connection.sender.clone();
            spawn_request_worker(
                workers,
                id,
                R::METHOD,
                move || Ok(serde_json::to_value(handler(snap, params).map_err(Into::into)?)),
                move |resp| {
                    let _ = sender.send(Message::Response(resp));
                },
            );
        }
        Err(response) => connection.sender.send(Message::Response(response))?,
    }
    Ok(())
}

fn dispatch_request(
    state: &GlobalState,
    connection: &Connection,
    workers: &mut Vec<JoinHandle<()>>,
    req: Request,
) -> anyhow::Result<()> {
    match req.method.as_str() {
        HoverRequest::METHOD => {
            dispatch_snapshot_request::<HoverRequest, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.hover(p),
            )?;
        }
        GotoDefinition::METHOD => {
            dispatch_snapshot_request::<GotoDefinition, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.goto_definition(p),
            )?;
        }
        GotoImplementation::METHOD => {
            dispatch_snapshot_request::<GotoImplementation, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.goto_implementation(p),
            )?;
        }
        GotoTypeDefinition::METHOD => {
            dispatch_snapshot_request::<GotoTypeDefinition, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.goto_type_definition(p),
            )?;
        }
        References::METHOD => {
            dispatch_snapshot_request::<References, _, _>(state, connection, workers, req, |s, p| {
                s.references(p)
            })?;
        }
        DocumentHighlightRequest::METHOD => {
            dispatch_snapshot_request::<DocumentHighlightRequest, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.document_highlight(p),
            )?;
        }
        WorkspaceSymbolRequest::METHOD => {
            dispatch_snapshot_request::<WorkspaceSymbolRequest, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.workspace_symbol(p),
            )?;
        }
        PrepareRenameRequest::METHOD => {
            dispatch_snapshot_request::<PrepareRenameRequest, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.prepare_rename(p),
            )?;
        }
        Rename::METHOD => {
            dispatch_snapshot_request::<Rename, _, _>(state, connection, workers, req, |s, p| {
                s.rename(p)
            })?;
        }
        TypeHierarchyPrepare::METHOD => {
            dispatch_snapshot_request::<TypeHierarchyPrepare, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.prepare_type_hierarchy(p),
            )?;
        }
        TypeHierarchySupertypes::METHOD => {
            dispatch_snapshot_request::<TypeHierarchySupertypes, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.type_hierarchy_supertypes(p),
            )?;
        }
        TypeHierarchySubtypes::METHOD => {
            dispatch_snapshot_request::<TypeHierarchySubtypes, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.type_hierarchy_subtypes(p),
            )?;
        }
        DocumentSymbolRequest::METHOD => {
            dispatch_snapshot_request::<DocumentSymbolRequest, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.document_symbols(p),
            )?;
        }
        Completion::METHOD => {
            dispatch_snapshot_request::<Completion, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.completion(p),
            )?;
        }
        ResolveCompletionItem::METHOD => {
            dispatch_snapshot_request::<ResolveCompletionItem, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.resolve_completion_item(p),
            )?;
        }
        CodeActionRequest::METHOD => {
            dispatch_snapshot_request::<CodeActionRequest, _, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.code_actions(p),
            )?;
        }
        _ => {
            let response = Response::new_err(
                req.id,
                ErrorCode::MethodNotFound as i32,
                format!("unsupported request: {}", req.method),
            );
            connection.sender.send(Message::Response(response))?;
        }
    }
    Ok(())
}

fn cast_request<R>(req: Request) -> Result<(RequestId, R::Params), Response>
where
    R: lsp_types::request::Request,
{
    let id = req.id.clone();
    req.extract(R::METHOD)
        .map_err(|e| Response::new_err(id, ErrorCode::InvalidParams as i32, e.to_string()))
}

fn publish(params: PublishDiagnosticsParams) -> anyhow::Result<Notification> {
    Ok(Notification::new(
        PublishDiagnostics::METHOD.to_string(),
        serde_json::to_value(params)?,
    ))
}

/// Applies a notification to `state` and returns the notifications to send in response.
fn handle_notification(
    state: &mut GlobalState,
    not: Notification,
) -> anyhow::Result<Vec<Notification>> {
    let mut outgoing = Vec::new();
    match not.method.as_str() {
        DidOpenTextDocument::METHOD => {
            let params: lsp_types::DidOpenTextDocumentParams = serde_json::from_value(not.params)?;
            let doc = params.text_document;
            state.set_text(&doc.uri, doc.text);
            state.set_file_version(&doc.uri, Some(doc.version));
            outgoing.push(publish(state.diagnostics(&doc.uri, Some(doc.version)))?);
        }
        DidChangeTextDocument::METHOD => {
            let params: lsp_types::DidChangeTextDocumentParams =
                serde_json::from_value(not.params)?;
            let doc = params.text_document;
            // We advertise FULL sync, so the last change holds the whole document.
            if let Some(change) = params.content_changes.into_iter().last() {
                state.set_text(&doc.uri, change.text);
                state.set_file_version(&doc.uri, Some(doc.version));
                outgoing.push(publish(state.diagnostics(&doc.uri, Some(doc.version)))?);
            }
        }
        DidCloseTextDocument::METHOD => {
            let params: lsp_types::DidCloseTextDocumentParams = serde_json::from_value(not.params)?;
            let uri = params.text_document.uri;
            state.close(&uri);
            // A closed file has no diagnostics from us: clear whatever the client shows.
            outgoing.push(publish(state.diagnostics(&uri, None))?);
        }
        DidRenameFiles::METHOD => {
            let params: lsp_types::RenameFilesParams = serde_json::from_value(not.params)?;
            state.rename_files(&params.files);
        }
        _ => {}
    }
    Ok(outgoing)
}
