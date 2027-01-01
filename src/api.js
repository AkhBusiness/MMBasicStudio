// The page's only way to reach the app. Every call gives { value } or { error, cancelled }.
const { invoke } = window.__TAURI__.core
const { listen } = window.__TAURI__.event
const call = (name, args) => invoke(name, args).then(
  (value) => ({ value }),
  (e) => (e && e.error ? e : { error: String(e) })
)

window.api = {
  chooseFiles: () => call('choose_files'),
  chooseSound: () => call('choose_sound'),
  choosePicture: () => call('choose_picture'),
  picture: (file) => call('picture', { file }),
  chooseSubtitles: () => call('choose_subtitles'),
  convert: (file, wanted) => call('convert', { file, wanted }),
  cut: (file, part) => call('cut', { file, part }),
  edit: (file, fix, wanted) => call('edit', { file, fix, wanted }),
  sound: (file, mix, wanted) => call('sound', { file, mix, wanted }),
  subtitle: (file, words, way, wanted) => call('subtitle', { file, words, way, wanted }),
  lines: (file, words) => call('lines', { file, words }),
  merge: (files, wanted) => call('merge', { files, wanted }),
  movie: (parts, tops, songs, wanted) => call('movie', { parts, tops, songs, wanted }),
  details: (file) => call('details', { file }),
  still: (file, at) => call('still', { file, at }),
  savePicture: (file, at) => call('save_picture', { file, at }),
  saveMoviePicture: (layers, tops, size, name) => call('save_movie_picture', { layers, tops, size, name }),
  playable: (file) => window.__TAURI__.core.convertFileSrc(file),
  cancel: () => call('cancel'),
  folder: () => call('folder'),
  chooseFolder: () => call('choose_folder'),
  openFolder: () => call('open_folder'),
  showFile: (file) => call('show_file', { file }),
  saveResult: (file, stay) => call('save_result', { file, stay }),
  closingSeen: () => call('closing_seen'),
  closeWindow: () => call('close_window'),
  onClosing: (fn) => listen('closing', fn),
  settings: () => call('settings'),
  setSetting: (key, value) => call('set_setting', { key, value }),
  saveList: (items) => call('save_list', { items }),
  loadList: () => call('load_list'),
  notify: (title, text) => call('notify', { title, text }),
  openRelease: () => call('open_release'),
  onProgress: (fn) => listen('progress', (e) => fn(e.payload)),
  onDrag: (over, drop) => {
    listen('tauri://drag-enter', () => over(true))
    listen('tauri://drag-leave', () => over(false))
    listen('tauri://drag-drop', (e) => { over(false); drop(e.payload.paths) })
  }
}
