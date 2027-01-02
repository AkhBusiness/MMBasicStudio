//! What was made stays here, inside the app, until the user saves it in a folder:
//! %LOCALAPPDATA%\MMBasicStudio files\<number>\<name>
//! Every result has a folder of its own, so that it can have the name it will get.
use crate::convert::{free_name, Failure};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

const REMOVED: &str = "removed";
const LOCK: &str = "lock";

pub struct Results {
    root: PathBuf,
    /// Held open while the app runs. Another window of the app then uses a place of its own.
    _lock: Option<fs::File>,
    /// Whether the results are still there the next time. Only the first window keeps its list.
    pub lasting: bool,
    /// Made or being made since the page last said what is on its list.
    fresh: Mutex<HashSet<PathBuf>>,
}

fn lock(root: &Path) -> Option<fs::File> {
    fs::create_dir_all(root).ok()?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
    options.open(root.join(LOCK)).ok()
}

fn folders(root: &Path) -> Vec<PathBuf> {
    fs::read_dir(root).into_iter().flatten().flatten().map(|f| f.path()).filter(|f| f.is_dir()).collect()
}

/// What is still in use somewhere is marked, and goes away the next time.
fn drop_folder(folder: &Path) {
    let _ = fs::write(folder.join(REMOVED), "");
    let _ = fs::remove_dir_all(folder);
}

fn is_unfinished(file: &Path) -> bool {
    file.file_name().is_some_and(|n| n.to_string_lossy().starts_with("MMBasicStudio unfinished"))
}

fn texts(value: &Value, found: &mut Vec<PathBuf>) {
    match value {
        Value::String(text) => found.push(text.into()),
        Value::Array(all) => all.iter().for_each(|v| texts(v, found)),
        Value::Object(all) => all.values().for_each(|v| texts(v, found)),
        _ => {}
    }
}

impl Results {
    pub fn new(app: &str) -> Self {
        Self::at(&std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join(format!("{app} files")))
    }

    fn at(base: &Path) -> Self {
        let first = base.join("list");
        if let Some(held) = lock(&first) {
            // Left by other windows that were not closed normally. Those still open hold their lock.
            for other in folders(base).into_iter().filter(|f| *f != first) {
                if lock(&other).is_some() {
                    let _ = fs::remove_dir_all(other);
                }
            }
            return Self { root: first, _lock: Some(held), lasting: true, fresh: Mutex::default() };
        }
        let root = base.join(format!("window {}", std::process::id()));
        Self { _lock: lock(&root), root, lasting: false, fresh: Mutex::default() }
    }

    /// A new empty folder for one result.
    pub fn room(&self) -> Result<PathBuf, Failure> {
        for n in 1.. {
            let folder = self.root.join(n.to_string());
            match fs::create_dir(&folder) {
                Ok(()) => {
                    self.fresh.lock().unwrap().insert(folder.clone());
                    return Ok(folder);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(why(&e)),
            }
        }
        unreachable!()
    }

    /// Nothing was made in this one.
    pub fn give_back(&self, folder: &Path) {
        drop_folder(folder);
        self.fresh.lock().unwrap().remove(folder);
    }

    pub fn holds(&self, file: &Path) -> bool {
        file.parent().and_then(Path::parent) == Some(&self.root)
    }

    /// Deletes what is not on the list anymore.
    pub fn tidy(&self, items: &Value) {
        let mut named = vec![];
        texts(items, &mut named);
        let used: HashSet<_> = named.iter().filter(|f| self.holds(f)).filter_map(|f| f.parent()).collect();
        let mut fresh = self.fresh.lock().unwrap();
        for folder in folders(&self.root) {
            if used.contains(folder.as_path()) {
                fresh.remove(&folder);
            } else if !fresh.contains(&folder) {
                drop_folder(&folder);
            }
        }
    }

    /// When the app opens: says which results are gone, and adds those that a crash kept off the list.
    pub fn check(&self, items: &mut Vec<Value>) {
        let mut named = vec![];
        for item in items.iter_mut() {
            texts(item, &mut named);
            // Until 0.17.0 it was called "file".
            let made = item["out"].as_str().or(item["file"].as_str());
            if item["state"] == "done" && !made.is_some_and(|f| Path::new(f).is_file()) {
                item["gone"] = json!(true);
            }
        }
        if !self.lasting {
            return;
        }
        for folder in folders(&self.root) {
            if named.iter().any(|f| f.parent() == Some(&folder)) {
                continue;
            }
            let files: Vec<_> = fs::read_dir(&folder).into_iter().flatten().flatten().map(|f| f.path()).collect();
            match &files[..] {
                [file] if !is_unfinished(file) && !file.ends_with(REMOVED) => {
                    let bytes = file.metadata().map_or(0, |m| m.len());
                    items.push(json!({ "path": file, "out": file, "state": "done", "unsaved": true, "bytes": bytes }));
                }
                _ => drop_folder(&folder),
            }
        }
    }

    /// Puts a result in the user's folder. With `stay`, something still needs it here too.
    pub fn save(&self, file: &Path, stay: bool, folder: &Path) -> Result<PathBuf, Failure> {
        if !self.holds(file) || !file.is_file() {
            return Err(Failure::new("The file was deleted or moved."));
        }
        let [stem, extension] = [file.file_stem(), file.extension()].map(|n| n.unwrap_or_default().to_string_lossy().into_owned());
        let to = free_name(folder, &stem, &extension);
        // On the same drive this takes no time. It fails while the file is in use.
        if !stay && fs::rename(file, &to).is_ok() {
            return Ok(to);
        }
        let part = folder.join(format!("MMBasicStudio unfinished save {}.{extension}", std::process::id()));
        let made = fs::copy(file, &part).and_then(|_| fs::rename(&part, &to));
        if let Err(e) = made {
            let _ = fs::remove_file(&part);
            return Err(why(&e));
        }
        Ok(to)
    }

    pub fn close(&self) {
        if !self.lasting {
            for folder in folders(&self.root) {
                drop_folder(&folder);
            }
        }
    }
}

fn why(e: &io::Error) -> Failure {
    Failure::new(match e.kind() {
        io::ErrorKind::StorageFull => "The disk is full.",
        _ => "MMBasicStudio may not read this file or save in this folder.",
    })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn results_stay_until_they_are_saved() {
        let base = std::env::temp_dir().join(format!("mmbs results تجربة {}", std::process::id()));
        let out = base.join("out");
        fs::create_dir_all(&out).unwrap();
        let first = Results::at(&base.join("files"));
        let make = |r: &Results, name: &str| {
            let file = r.room().unwrap().join(name);
            fs::write(&file, name).unwrap();
            file
        };
        let [a, b, c] = ["فيلم a.mp4", "b.mp4", "c.mp4"].map(|n| make(&first, n));
        // None is on the list yet, and none is lost for it.
        first.tidy(&json!([]));
        assert!(a.exists() && b.exists() && c.exists());
        first.tidy(&json!([{ "out": a }, { "movie": [{ "path": b }] }, { "prev": { "out": c } }]));
        assert!(a.exists() && b.exists() && c.exists());
        // Taken off the list.
        first.tidy(&json!([{ "out": a }, { "movie": [{ "path": b }] }]));
        assert!(a.exists() && b.exists() && !c.exists());

        // Saved with its own name, and with another when that is taken.
        let copy = first.save(&a, true, &out).unwrap();
        assert!(a.exists() && copy == out.join("فيلم a.mp4"));
        let moved = first.save(&a, false, &out).unwrap();
        assert!(!a.exists() && moved == out.join("فيلم a (2).mp4"));
        assert_eq!(first.save(&a, false, &out).unwrap_err().error, "The file was deleted or moved.");
        assert_eq!(first.save(&copy, false, &out).unwrap_err().error, "The file was deleted or moved.");
        // While something reads it, it is copied.
        let held = std::os::windows::fs::OpenOptionsExt::share_mode(fs::OpenOptions::new().read(true), 1).open(&b).unwrap();
        assert!(first.save(&b, false, &out).unwrap().exists() && b.exists());
        drop(held);
        assert!(first.save(&b, false, &base.join("gone")).is_err() && b.exists());

        // A second window does not touch the first one's, and leaves nothing.
        let second = Results::at(&base.join("files"));
        assert!(first.lasting && !second.lasting);
        let d = make(&second, "d.mp4");
        second.tidy(&json!([{ "out": d }]));
        assert!(b.exists() && d.exists());
        second.close();
        assert!(!d.exists() && b.exists());
        drop(second);

        // A crash: one result never got on the list, one was being made, and one was deleted by hand.
        let e = make(&first, "e.mp4");
        fs::write(first.room().unwrap().join("MMBasicStudio unfinished 1.mp4"), "x").unwrap();
        let gone = first.room().unwrap().join("f.mp4");
        drop(first);
        let again = Results::at(&base.join("files"));
        let mut items = vec![json!({ "path": "x", "state": "done", "file": b }), json!({ "path": "y", "state": "done", "out": gone, "unsaved": true })];
        again.check(&mut items);
        assert_eq!((items.len(), &items[0]["gone"], &items[1]["gone"]), (3, &Value::Null, &json!(true)));
        assert_eq!((&items[2]["out"], &items[2]["unsaved"]), (&json!(e), &json!(true)));
        assert_eq!(folders(&again.root).len(), 2 + usize::from(gone.parent().unwrap().exists()));
        drop(again);
        fs::remove_dir_all(base).unwrap();
    }
}
