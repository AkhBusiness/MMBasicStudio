#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod convert;

use convert::{Converter, Details, Failure, Fix, Line, Mix, Part, Progress, Wanted, Way, Words};
use pmm_common::settings::Settings;
use serde::Serialize;
use std::{collections::HashMap, path::PathBuf, sync::Mutex};
use tauri::{ipc::Response, AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

struct Shared {
    converter: Converter,
    settings: Settings,
    /// The files made since the app opened. The page knows them by their place in this list.
    saved: Mutex<Vec<PathBuf>>,
}

#[derive(Serialize)]
struct Saved {
    id: usize,
    bytes: u64,
}

fn save_folder(app: &AppHandle, shared: &Shared) -> PathBuf {
    shared
        .settings
        .get("folder")
        .map(PathBuf::from)
        .filter(|f| f.is_dir())
        .or_else(|| app.path().video_dir().ok())
        .unwrap_or_default()
}

const KNOWN: [&str; 33] = [
    "mp4", "mkv", "webm", "mov", "avi", "wmv", "flv", "m4v", "mpg", "mpeg", "ts", "mts", "m2ts", "3gp", "vob", "ogv", "asf", "mxf",
    "mp3", "m4a", "wav", "flac", "aac", "ogg", "opus", "wma", "aif", "aiff", "ac3", "amr", "mka", "m4b", "dts",
];

#[tauri::command(async)]
fn choose_files(window: tauri::WebviewWindow) -> Vec<PathBuf> {
    let dialog = window.app_handle().dialog().file().set_parent(&window);
    let picked = dialog.add_filter("Video, audio", &KNOWN).add_filter("*.*", &["*"]).blocking_pick_files();
    picked.into_iter().flatten().filter_map(|p| p.into_path().ok()).collect()
}

#[tauri::command(async)]
fn choose_sound(window: tauri::WebviewWindow) -> Option<PathBuf> {
    let dialog = window.app_handle().dialog().file().set_parent(&window);
    dialog.add_filter("Video, audio", &KNOWN).add_filter("*.*", &["*"]).blocking_pick_file()?.into_path().ok()
}

#[tauri::command(async)]
fn choose_subtitles(window: tauri::WebviewWindow) -> Option<PathBuf> {
    let dialog = window.app_handle().dialog().file().set_parent(&window);
    dialog.add_filter("SRT, ASS, SSA, VTT", &["srt", "ass", "ssa", "vtt"]).blocking_pick_file()?.into_path().ok()
}

#[tauri::command(async)]
fn convert(file: PathBuf, wanted: Wanted, app: AppHandle, shared: State<Shared>) -> Result<Saved, Failure> {
    let folder = save_folder(&app, &shared);
    keep(shared.converter.convert(&file, &wanted, &folder, tell(&app))?, &shared)
}

#[tauri::command(async)]
fn cut(file: PathBuf, part: Part, app: AppHandle, shared: State<Shared>) -> Result<Saved, Failure> {
    let folder = save_folder(&app, &shared);
    keep(shared.converter.cut(&file, &part, &folder, tell(&app))?, &shared)
}

#[tauri::command(async)]
fn edit(file: PathBuf, fix: Fix, wanted: Wanted, app: AppHandle, shared: State<Shared>) -> Result<Saved, Failure> {
    let folder = save_folder(&app, &shared);
    keep(shared.converter.edit(&file, fix, &wanted, &folder, tell(&app))?, &shared)
}

#[tauri::command(async)]
fn sound(file: PathBuf, mix: Mix, wanted: Wanted, app: AppHandle, shared: State<Shared>) -> Result<Saved, Failure> {
    let folder = save_folder(&app, &shared);
    keep(shared.converter.sound(&file, &mix, &wanted, &folder, tell(&app))?, &shared)
}

#[tauri::command(async)]
fn subtitle(file: PathBuf, words: Words, way: Way, wanted: Wanted, app: AppHandle, shared: State<Shared>) -> Result<Saved, Failure> {
    let folder = save_folder(&app, &shared);
    keep(shared.converter.subtitle(&file, &words, way, &wanted, &folder, tell(&app))?, &shared)
}

/// What is said in a subtitle file or track, to show it over the video.
#[tauri::command(async)]
fn lines(file: PathBuf, words: Words, shared: State<Shared>) -> Result<Vec<Line>, Failure> {
    shared.converter.lines(&file, &words)
}

#[tauri::command(async)]
fn merge(files: Vec<PathBuf>, wanted: Wanted, app: AppHandle, shared: State<Shared>) -> Result<Saved, Failure> {
    let folder = save_folder(&app, &shared);
    keep(shared.converter.merge(&files, &wanted, &folder, tell(&app))?, &shared)
}

fn tell(app: &AppHandle) -> impl FnMut(Progress) + '_ {
    |p| {
        let _ = app.emit("progress", p);
    }
}

fn keep(made: PathBuf, shared: &Shared) -> Result<Saved, Failure> {
    let bytes = made.metadata().map_or(0, |m| m.len());
    let mut saved = shared.saved.lock().unwrap();
    saved.push(made);
    Ok(Saved { id: saved.len() - 1, bytes })
}

/// Looks at a file for the screens that play it, and lets the page play it.
#[tauri::command(async)]
fn details(file: PathBuf, app: AppHandle, shared: State<Shared>) -> Result<Details, Failure> {
    let details = shared.converter.details(&file)?;
    // If this fails, the page shows still pictures instead.
    let _ = app.asset_protocol_scope().allow_file(&file);
    Ok(details)
}

#[tauri::command(async)]
fn still(file: PathBuf, at: f64, shared: State<Shared>) -> Result<Response, Failure> {
    shared.converter.still(&file, at).map(Response::new)
}

#[tauri::command(async)]
fn cancel(shared: State<Shared>) {
    shared.converter.cancel()
}

#[tauri::command]
fn folder(app: AppHandle, shared: State<Shared>) -> String {
    save_folder(&app, &shared).to_string_lossy().into_owned()
}

#[tauri::command(async)]
fn choose_folder(window: tauri::WebviewWindow, shared: State<Shared>) -> Result<String, Failure> {
    let app = window.app_handle();
    let now = save_folder(app, &shared);
    let picked = app.dialog().file().set_parent(&window).set_directory(&now).blocking_pick_folder();
    if let Some(path) = picked.and_then(|p| p.into_path().ok()) {
        shared
            .settings
            .set("folder", &path.to_string_lossy())
            .map_err(|_| Failure::new("Could not save the folder choice."))?;
    }
    Ok(save_folder(app, &shared).to_string_lossy().into_owned())
}

#[tauri::command(async)]
fn open_folder(app: AppHandle, shared: State<Shared>) -> Result<(), Failure> {
    let folder = save_folder(&app, &shared);
    app.opener().open_path(folder.to_string_lossy(), None::<&str>).map_err(|_| Failure::new("Could not open the folder."))
}

#[tauri::command(async)]
fn show_file(id: usize, app: AppHandle, shared: State<Shared>) -> Result<(), Failure> {
    let file = shared.saved.lock().unwrap().get(id).cloned().filter(|f| f.exists());
    let file = file.ok_or_else(|| Failure::new("The file was deleted or moved."))?;
    app.opener().reveal_item_in_dir(file).map_err(|_| Failure::new("Could not open the folder."))
}

/// What the page may keep in the settings file.
const CHOICES: [&str; 5] = ["language", "format", "quality", "height", "sound"];

#[tauri::command]
fn settings(shared: State<Shared>) -> HashMap<&'static str, String> {
    CHOICES.iter().filter_map(|key| Some((*key, shared.settings.get(key)?))).collect()
}

#[tauri::command]
fn set_setting(key: String, value: String, shared: State<Shared>) -> Result<(), Failure> {
    let failed = || Failure::new("Could not save the setting.");
    if !CHOICES.contains(&key.as_str()) {
        return Err(failed());
    }
    shared.settings.set(&key, &value).map_err(|_| failed())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let tools = app.path().resource_dir()?.join("vendor");
            app.manage(Shared { converter: Converter::new(tools), settings: Settings::new("MMBasicStudio"), saved: Mutex::default() });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            choose_files, choose_sound, choose_subtitles, convert, cut, edit, sound, subtitle, lines, merge, details, still, cancel, folder, choose_folder, open_folder, show_file, settings, set_setting
        ])
        .on_window_event(|window, event| {
            // Do not leave a conversion running after the window is gone.
            if let tauri::WindowEvent::Destroyed = event {
                window.state::<Shared>().converter.close();
            }
        })
        .run(tauri::generate_context!())
        .expect("MMBasicStudio could not start");
}
