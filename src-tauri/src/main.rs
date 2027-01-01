#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod convert;
mod results;
mod steady;

use convert::{Converter, Details, Failure, Fix, Layer, Line, Mix, Part, Piece, Progress, Song, Top, Wanted, Way, Words};
use pmm_common::{settings::Settings, store::Store};
use results::Results;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{ipc::Response, AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use tauri_winrt_notification::Toast;

struct Shared {
    converter: Converter,
    settings: Settings,
    store: Store,
    results: Results,
    /// When the window was asked to close, until the page answers.
    closing: Mutex<Option<Instant>>,
}

#[derive(Serialize)]
struct Made {
    file: PathBuf,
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
fn choose_picture(window: tauri::WebviewWindow) -> Option<PathBuf> {
    let dialog = window.app_handle().dialog().file().set_parent(&window);
    dialog.add_filter("PNG, JPG, WebP, BMP", &["png", "jpg", "jpeg", "webp", "bmp"]).blocking_pick_file()?.into_path().ok()
}

#[tauri::command(async)]
fn choose_subtitles(window: tauri::WebviewWindow) -> Option<PathBuf> {
    let dialog = window.app_handle().dialog().file().set_parent(&window);
    dialog.add_filter("SRT, ASS, SSA, VTT", &["srt", "ass", "ssa", "vtt"]).blocking_pick_file()?.into_path().ok()
}

#[tauri::command(async)]
fn convert(file: PathBuf, wanted: Wanted, app: AppHandle, shared: State<Shared>) -> Result<Made, Failure> {
    make(&shared, |folder| shared.converter.convert(&file, &wanted, folder, tell(&app)))
}

/// A part to cut out. When several are saved at once, they are numbered.
#[derive(Deserialize)]
struct Numbered {
    #[serde(flatten)]
    part: Part,
    number: Option<usize>,
    of: Option<usize>,
}

impl Numbered {
    /// "part 03" when there are 12, so that they stay in order in a folder.
    fn name(&self) -> String {
        let digits = self.of.unwrap_or(1).to_string().len();
        self.number.map_or("cut".into(), |n| format!("part {n:0digits$}"))
    }
}

#[tauri::command(async)]
fn cut(file: PathBuf, part: Numbered, app: AppHandle, shared: State<Shared>) -> Result<Made, Failure> {
    make(&shared, |folder| shared.converter.cut(&file, &part.part, &part.name(), folder, tell(&app)))
}

#[tauri::command(async)]
fn edit(file: PathBuf, fix: Fix, wanted: Wanted, app: AppHandle, shared: State<Shared>) -> Result<Made, Failure> {
    make(&shared, |folder| shared.converter.edit(&file, fix, &wanted, folder, tell(&app)))
}

#[tauri::command(async)]
fn sound(file: PathBuf, mix: Mix, wanted: Wanted, app: AppHandle, shared: State<Shared>) -> Result<Made, Failure> {
    make(&shared, |folder| shared.converter.sound(&file, &mix, &wanted, folder, tell(&app)))
}

#[tauri::command(async)]
fn subtitle(file: PathBuf, words: Words, way: Way, wanted: Wanted, app: AppHandle, shared: State<Shared>) -> Result<Made, Failure> {
    make(&shared, |folder| shared.converter.subtitle(&file, &words, way, &wanted, folder, tell(&app)))
}

/// What is said in a subtitle file or track, to show it over the video.
#[tauri::command(async)]
fn lines(file: PathBuf, words: Words, shared: State<Shared>) -> Result<Vec<Line>, Failure> {
    shared.converter.lines(&file, &words)
}

#[tauri::command(async)]
fn merge(files: Vec<PathBuf>, wanted: Wanted, app: AppHandle, shared: State<Shared>) -> Result<Made, Failure> {
    make(&shared, |folder| shared.converter.merge(&files, &wanted, folder, tell(&app)))
}

#[tauri::command(async)]
fn movie(parts: Vec<Piece>, tops: Vec<Top>, songs: Vec<Song>, wanted: Wanted, app: AppHandle, shared: State<Shared>) -> Result<Made, Failure> {
    make(&shared, |folder| shared.converter.movie(&parts, &tops, &songs, &wanted, folder, tell(&app)))
}

fn tell(app: &AppHandle) -> impl FnMut(Progress) + '_ {
    |p| {
        let _ = app.emit("progress", p);
    }
}

/// Makes something that stays in the app until it is saved.
fn make(shared: &Shared, work: impl FnOnce(&Path) -> Result<PathBuf, Failure>) -> Result<Made, Failure> {
    let folder = shared.results.room()?;
    match work(&folder) {
        Ok(file) => Ok(Made { bytes: file.metadata().map_or(0, |m| m.len()), file }),
        Err(e) => {
            shared.results.give_back(&folder);
            Err(e)
        }
    }
}

/// Puts something that was made in the user's folder, and says where it is.
#[tauri::command(async)]
fn save_result(file: PathBuf, stay: bool, app: AppHandle, shared: State<Shared>) -> Result<PathBuf, Failure> {
    shared.results.save(&file, stay, &save_folder(&app, &shared))
}

/// Looks at a file for the screens that play it, and lets the page play it.
#[tauri::command(async)]
fn details(file: PathBuf, app: AppHandle, shared: State<Shared>) -> Result<Details, Failure> {
    let details = shared.converter.details(&file)?;
    // If this fails, the page shows still pictures instead.
    let _ = app.asset_protocol_scope().allow_file(&file);
    Ok(details)
}

/// The size of a picture to put on a movie. It also lets the page show it.
#[tauri::command(async)]
fn picture(file: PathBuf, app: AppHandle, shared: State<Shared>) -> Result<(f64, f64), Failure> {
    let size = shared.converter.picture(&file)?;
    app.asset_protocol_scope().allow_file(&file).map_err(|_| Failure::new("This picture cannot be used."))?;
    Ok(size)
}

#[tauri::command(async)]
fn still(file: PathBuf, at: f64, shared: State<Shared>) -> Result<Response, Failure> {
    shared.converter.still(&file, at).map(Response::new)
}

fn name_of(file: &std::path::Path) -> String {
    file.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Saves the picture at a moment of a video, and says how the new file is called.
#[tauri::command(async)]
fn save_picture(file: PathBuf, at: f64, app: AppHandle, shared: State<Shared>) -> Result<String, Failure> {
    shared.converter.save_picture(&file, at, &save_folder(&app, &shared)).map(|f| name_of(&f))
}

#[tauri::command(async)]
fn save_movie_picture(layers: Vec<Layer>, tops: Vec<Top>, size: (u32, u32), name: PathBuf, app: AppHandle, shared: State<Shared>) -> Result<String, Failure> {
    shared.converter.save_movie_picture(&layers, &tops, size, &name, &save_folder(&app, &shared)).map(|f| name_of(&f))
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
fn show_file(file: PathBuf, app: AppHandle) -> Result<(), Failure> {
    if !file.exists() {
        return Err(Failure::new("The file was deleted or moved."));
    }
    app.opener().reveal_item_in_dir(file).map_err(|_| Failure::new("Could not open the folder."))
}

#[tauri::command(async)]
fn save_list(mut items: Vec<Value>, shared: State<Shared>) -> Result<(), Failure> {
    items.retain(Value::is_object);
    let items = Value::Array(items);
    shared.store.save(&items).map_err(|_| Failure::new("Could not save the list."))?;
    // Only once the list is safe.
    shared.results.tidy(&items);
    Ok(())
}

#[tauri::command(async)]
fn load_list(shared: State<Shared>) -> Vec<Value> {
    let mut items = match shared.store.load() {
        Value::Array(items) => items,
        _ => vec![],
    };
    items.retain(Value::is_object);
    shared.results.check(&mut items);
    items
}

/// The page was asked whether the window can close, and is on it.
#[tauri::command]
fn closing_seen(shared: State<Shared>) {
    *shared.closing.lock().unwrap() = None;
}

#[tauri::command]
fn close_window(window: tauri::WebviewWindow) {
    let _ = window.destroy();
}

/// A Windows notification. Clicking it brings the window forward.
#[tauri::command(async)]
fn notify(title: String, text: String, app: AppHandle) -> bool {
    let id = app.config().identifier.clone();
    let toast = Toast::new(&id).title(&title).text1(&text).on_activated(move |_| {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
        Ok(())
    });
    toast.show().is_ok()
}

#[tauri::command(async)]
fn open_release(app: AppHandle) -> Result<(), Failure> {
    let page = "https://github.com/AkhBusiness/MMBasicStudio/releases/latest";
    app.opener().open_url(page, None::<&str>).map_err(|_| Failure::new("Could not open the download page."))
}

/// What the page may keep in the settings file.
const CHOICES: [&str; 6] = ["language", "format", "quality", "height", "sound", "hidden"];

#[tauri::command]
fn settings(app: AppHandle, shared: State<Shared>) -> HashMap<&'static str, String> {
    let mut all: HashMap<_, _> = CHOICES.iter().filter_map(|key| Some((*key, shared.settings.get(key)?))).collect();
    all.insert("version", app.package_info().version.to_string());
    all.insert("lasting", if shared.results.lasting { "yes" } else { "" }.into());
    all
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
    let mut context = tauri::generate_context!();
    // Tests set this, so that the window does not jump in front of someone who is using the computer.
    if std::env::var_os("MMBASICSTUDIO_QUIET").is_some() {
        for window in &mut context.config_mut().app.windows {
            window.focus = false;
        }
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let tools = app.path().resource_dir()?.join("vendor");
            app.manage(Shared {
                converter: Converter::new(tools),
                settings: Settings::new("MMBasicStudio"),
                store: Store::new("MMBasicStudio", "list"),
                results: Results::new("MMBasicStudio"),
                closing: Mutex::default(),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            choose_files, choose_sound, choose_picture, picture, choose_subtitles, convert, cut, edit, sound, subtitle, lines, merge, movie, details, still, save_picture, save_movie_picture, cancel, folder, choose_folder, open_folder, show_file, settings, set_setting,
            save_result, save_list, load_list, closing_seen, close_window, notify, open_release
        ])
        .on_window_event(|window, event| {
            let shared = window.state::<Shared>();
            match event {
                // The page first looks whether there is unsaved work. If it does not answer, closing again works.
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    let mut closing = shared.closing.lock().unwrap();
                    if closing.is_none_or(|asked| asked.elapsed() < Duration::from_secs(3)) && window.emit("closing", ()).is_ok() {
                        closing.get_or_insert_with(Instant::now);
                        api.prevent_close();
                    }
                }
                // Do not leave a conversion running after the window is gone.
                tauri::WindowEvent::Destroyed => {
                    shared.converter.close();
                    shared.results.close();
                }
                _ => {}
            }
        })
        .run(context)
        .expect("MMBasicStudio could not start");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_are_numbered_in_order() {
        let name = |json: Value| serde_json::from_value::<Numbered>(json).unwrap().name();
        assert_eq!(name(json!({ "start": 1, "end": 2 })), "cut");
        assert_eq!(name(json!({ "start": 1, "end": 2, "number": 3, "of": 4 })), "part 3");
        assert_eq!(name(json!({ "start": 1, "end": 2, "number": 3, "of": 12 })), "part 03");
    }
}
