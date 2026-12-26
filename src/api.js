// The page's only way to reach the app. Every call gives { value } or { error, cancelled }.
const { invoke } = window.__TAURI__.core
const { listen } = window.__TAURI__.event
const call = (name, args) => invoke(name, args).then(
  (value) => ({ value }),
  (e) => (e && e.error ? e : { error: String(e) })
)

window.api = {
  chooseFiles: () => call('choose_files'),
  convert: (file, wanted) => call('convert', { file, wanted }),
  cancel: () => call('cancel'),
  folder: () => call('folder'),
  chooseFolder: () => call('choose_folder'),
  openFolder: () => call('open_folder'),
  showFile: (id) => call('show_file', { id }),
  settings: () => call('settings'),
  setSetting: (key, value) => call('set_setting', { key, value }),
  onProgress: (fn) => listen('progress', (e) => fn(e.payload)),
  onDrag: (over, drop) => {
    listen('tauri://drag-enter', () => over(true))
    listen('tauri://drag-leave', () => over(false))
    listen('tauri://drag-drop', (e) => { over(false); drop(e.payload.paths) })
  }
}
