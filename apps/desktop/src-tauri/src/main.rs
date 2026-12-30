//! The desktop app. Each command passes its request on to the session.

// Without this, Windows would also open a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

use dupfinder_desktop::{
    Checked, Done, ProgressText, QuarantineRow, Results, Session, Start, media,
};
use tauri::http::{Request, Response, StatusCode, header};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

type Result<T> = std::result::Result<T, String>;

#[tauri::command(async)]
fn start(session: State<Session>) -> Result<Start> {
    session.start()
}

#[tauri::command]
fn cancel(session: State<Session>) {
    session.cancel();
}

/// Returns nothing if the user closes the dialog.
fn pick_folders(app: &AppHandle, window: &WebviewWindow, title: &str) -> Vec<PathBuf> {
    let dialog = app.dialog().file().set_parent(window).set_title(title);
    let folders = dialog.blocking_pick_folders().unwrap_or_default();
    folders
        .into_iter()
        .filter_map(|folder| folder.into_path().ok())
        .collect()
}

#[tauri::command(async)]
fn set_kind(session: State<Session>, kind: String) -> Result<Vec<String>> {
    session.set_kind(&kind)
}

#[tauri::command(async)]
fn add_folders(app: AppHandle, window: WebviewWindow, session: State<Session>) -> Vec<String> {
    session.add_folders(pick_folders(&app, &window, "Choose folders to scan"))
}

#[tauri::command]
fn remove_folder(session: State<Session>, index: usize) -> Vec<String> {
    session.remove_folder(index)
}

#[tauri::command(async)]
fn scan(session: State<Session>, progress: Channel<ProgressText>) -> Result<Option<Results>> {
    session.scan(&|text| drop(progress.send(text)))
}

#[tauri::command(async)]
fn results(session: State<Session>) -> Result<Option<Results>> {
    session.results()
}

#[tauri::command(async)]
fn keep_both(session: State<Session>, a: usize, b: usize) -> Result<()> {
    session.keep_both(a, b)
}

#[tauri::command(async)]
fn compare_again(session: State<Session>, a: usize, b: usize) -> Result<()> {
    session.compare_again(a, b)
}

#[tauri::command(async)]
fn check(session: State<Session>, ids: Vec<usize>) -> Result<Checked> {
    session.check(&ids)
}

#[tauri::command(async)]
fn check_broken(session: State<Session>, ids: Vec<usize>) -> Result<Checked> {
    session.check_broken(&ids)
}

#[tauri::command(async)]
fn clean(session: State<Session>, progress: Channel<ProgressText>) -> Result<Done> {
    session.clean(&|text| drop(progress.send(text)))
}

#[tauri::command(async)]
fn quarantine(session: State<Session>) -> Result<Vec<QuarantineRow>> {
    session.quarantine()
}

#[tauri::command(async)]
fn restore(session: State<Session>, ids: Vec<i64>) -> Result<Done> {
    session.restore(&ids)
}

#[tauri::command(async)]
fn delete(session: State<Session>, ids: Vec<i64>, typed: String) -> Result<Done> {
    session.delete(&ids, &typed)
}

#[tauri::command(async)]
fn protect(app: AppHandle, window: WebviewWindow, session: State<Session>) -> Result<Vec<String>> {
    session.protect(&pick_folders(&app, &window, "Choose folders to protect"))
}

#[tauri::command(async)]
fn unprotect(session: State<Session>, index: usize) -> Result<Vec<String>> {
    session.unprotect(index)
}

#[tauri::command(async)]
fn show_in_folder(session: State<Session>, id: usize) -> Result<()> {
    let path = session.file(id).ok_or("This file is not in the results.")?;
    dupfinder_platform::show_in_folder(&path).map_err(|e| e.to_string())
}

fn failed(status: StatusCode) -> Response<Vec<u8>> {
    let mut response = Response::new(Vec::new());
    *response.status_mut() = status;
    response
}

fn requested_file(session: &Session, request: &Request<Vec<u8>>) -> Option<PathBuf> {
    let id = request.uri().path().trim_start_matches('/').parse().ok()?;
    session.file(id)
}

/// Answers the requests of the previews for `picture://localhost/<file id>`.
fn serve_picture(session: &Session, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let path = requested_file(session, request);
    let bytes = path.and_then(|path| media::read_picture(&path).ok().flatten());
    let Some(bytes) = bytes else {
        return failed(StatusCode::NOT_FOUND);
    };
    let Some(kind) = media::picture_type(&bytes) else {
        return failed(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    };
    Response::builder()
        .header(header::CONTENT_TYPE, kind)
        .header(header::CACHE_CONTROL, "no-store")
        .body(bytes)
        .unwrap_or_else(|_| failed(StatusCode::INTERNAL_SERVER_ERROR))
}

/// Answers the player's requests for `music://localhost/<file id>`.
fn serve_music(session: &Session, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let Some(path) = requested_file(session, request) else {
        return failed(StatusCode::NOT_FOUND);
    };
    let range = request.headers().get(header::RANGE);
    let range = range.and_then(|range| range.to_str().ok());
    match media::read_part(&path, range, session.has_part_of_song(&path)) {
        Ok(Some(part)) => {
            let end = (part.start + part.bytes.len() as u64).saturating_sub(1);
            let range = format!("bytes {}-{end}/{}", part.start, part.total);
            Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_TYPE, part.kind)
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CONTENT_LENGTH, part.bytes.len())
                .header(header::CONTENT_RANGE, range)
                .header(header::CACHE_CONTROL, "no-store")
                .body(part.bytes)
                .unwrap_or_else(|_| failed(StatusCode::INTERNAL_SERVER_ERROR))
        }
        Ok(None) => failed(StatusCode::RANGE_NOT_SATISFIABLE),
        Err(_) => failed(StatusCode::NOT_FOUND),
    }
}

fn main() -> ExitCode {
    let Some(data) = dupfinder_platform::data_dir() else {
        eprintln!("error: no data folder found");
        return ExitCode::FAILURE;
    };
    let result = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Session::new(data.join("library.db")))
        .register_asynchronous_uri_scheme_protocol("music", |context, request, responder| {
            let app = context.app_handle().clone();
            // Reading can be slow, and this thread also draws the window.
            tauri::async_runtime::spawn_blocking(move || {
                responder.respond(serve_music(&app.state::<Session>(), &request));
            });
        })
        .register_asynchronous_uri_scheme_protocol("picture", |context, request, responder| {
            let app = context.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                responder.respond(serve_picture(&app.state::<Session>(), &request));
            });
        })
        .invoke_handler(tauri::generate_handler![
            start,
            cancel,
            set_kind,
            add_folders,
            remove_folder,
            scan,
            results,
            keep_both,
            compare_again,
            check,
            check_broken,
            clean,
            quarantine,
            restore,
            delete,
            protect,
            unprotect,
            show_in_folder,
        ])
        .run(tauri::generate_context!());
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
