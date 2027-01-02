// The page: a list of files, converted one after another.
const $ = (id) => document.getElementById(id)
const files = []
let running = false

let message = ''
function say(text) {
  message = text
  $('message').textContent = t(text)
  $('message').classList.toggle('error', !!text)
  $('message').hidden = !text
}

function clock(s) {
  s = Math.round(s)
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = String(s % 60).padStart(2, '0')
  return h ? `${h}:${String(m).padStart(2, '0')}:${sec}` : `${m}:${sec}`
}
const nameOf = (format) => ({ webm: 'WebM', hevc: 'MP4 H.265' })[format] ?? format.toUpperCase()

// A small file is shown as 0.35, a large one as 120.4. Rounded up, so that a limit never looks broken by rounding.
const megabytes = (bytes) => (bytes < 1e6 ? Math.ceil(bytes / 1e4) / 100 : Math.round(bytes / 1e5) / 10)

// ---- What to make ----

const CHOICES = ['format', 'quality', 'height', 'sound']
const VIDEO = ['mp4', 'hevc', 'mkv', 'webm', 'mov', 'avi', 'wmv', 'gif']
const isVideo = (format = $('format').value) => VIDEO.includes(format)
const isGif = (format = $('format').value) => format === 'gif'
const isExact = (format) => ['wav', 'flac'].includes(format)
// The format on top, and those that files on the list have of their own.
const formats = () => [$('format').value, ...files.filter((f) => f.format && canPickFormat(f)).map((f) => f.format)]

// Arabic digits work too.
const plainNumber = (text) => text.trim().replace(/[٠-٩]/g, (d) => '٠١٢٣٤٥٦٧٨٩'.indexOf(d)).replace(/[,٫]/, '.')

// The size limit as a number, null when there is none, or NaN when it makes no sense.
function limit() {
  const text = plainNumber($('fit').value)
  if (!text || formats().every(isExact)) return null
  return /^\d*\.?\d+$/.test(text) && Number(text) > 0 ? Number(text) : NaN
}

// WAV and FLAC keep the sound exactly, so there is nothing to choose for them.
function showChoices() {
  const used = formats(), video = used.some((f) => isVideo(f)), gif = used.some((f) => isGif(f))
  // A video that is not a GIF.
  const film = used.some((f) => isVideo(f) && !isGif(f))
  $('qualityRow').hidden = $('heightRow').hidden = !video
  $('soundRow').hidden = used.every((f) => isExact(f) || isGif(f))
  $('fitRow').hidden = used.every(isExact)
  const limited = limit() !== null
  // A limit makes a GIF smaller in size only. Its quality can still be chosen.
  $('quality').disabled = limited && video && !gif
  $('hint').textContent = [
    used.includes('hevc') && t('About half the size of a normal MP4. It can take longer to make, and some older devices cannot play it.'),
    gif && t('A GIF has no sound, and its file gets large. Use it for short videos, with a small picture size.'),
    limited && video && t(!film ? 'The picture is made smaller to fit this size.' : 'The quality is chosen to fit this size. The picture is made smaller if needed.')
  ].filter(Boolean).join(' ')
}

// What is chosen now, or null after saying what is wrong with it. `own` is a file's own format, if it has one.
function wanted(own) {
  const fit = limit()
  if (Number.isNaN(fit)) {
    say('Type a size in MB, such as 25.')
    $('fit').focus()
    return null
  }
  say('')
  return { format: own || $('format').value, quality: $('quality').value, height: Number($('height').value) || null, sound: $('sound').value, fit }
}

// In Arabic, an invisible mark keeps the parts in reading order around names such as MP4.
const dot = () => (language === 'ar' ? ' \u200f· ' : ' · ')

// ---- The list ----

// States: ready, waiting, active, done, failed, cancelled, and stopped: not finished when the app was closed.
// When it is done, `out` is what was made, and `unsaved` whether it is only in the app. `base` is what it is converted
// from when that is something made before, and `prev` what it was before it is converted again.
const TOOLS = [['Cut', (file) => openCut(fileOf(file))], ['Edit', (file) => openEdit(fileOf(file), file.format)], ['Sound', (file) => openSound(fileOf(file), file.format)], ['Subtitles', (file) => openSubs(fileOf(file), file.format)]]
const takeOff = (file) => removeFiles([file])
const BUTTONS = {
  ready: [...TOOLS, ['Remove', takeOff]],
  waiting: [['Cancel', cancel]],
  active: [['Cancel', cancel]],
  done: [['Remove', takeOff]],
  failed: [['Try again', retry], ['Remove', remove]],
  cancelled: [['Try again', retry], ['Remove', remove]],
  stopped: [['Start saving', retry], ['Remove', remove]]
}

function add(paths) {
  say('')
  for (const path of paths) {
    // A file that is still to be converted is not added twice.
    if (files.some((f) => f.path === path && !isJob(f) && !f.out && ['ready', 'waiting', 'active'].includes(f.state))) continue
    setState(Object.assign(newFile(path), { picked: true }), 'ready')
  }
}

function newFile(path) {
  const make = (tag, className) => Object.assign(document.createElement(tag), { className })
  const file = { path, row: make('li', 'item'), label: make('span', 'name'), status: make('span', 'state muted'), actions: make('div', 'actions'), bar: make('progress', ''), box: make('input', ''), choice: make('select', ''), face: null }
  file.label.dir = 'auto'
  file.label.textContent = path.split(/[\\/]/).pop()
  file.label.title = path
  file.bar.max = 100
  file.box.type = 'checkbox'
  file.box.addEventListener('change', () => { file.picked = file.box.checked; say(''); showList() })
  file.choice.addEventListener('change', () => { file.format = file.choice.value; showList() })
  const about = make('div', 'about'), second = make('div', 'second')
  second.append(file.actions, file.choice, file.status)
  about.append(file.label, second, file.bar)
  file.row.append(file.box, about)
  files.push(file)
  $('items').append(file.row)
  return file
}

// Something made on another screen. These do not follow what is chosen on the main one.
const isJob = (file) => file.movie || file.part || file.merge || file.fix || file.mix || file.words
function addJob(path, job) {
  const file = Object.assign(newFile(path), job)
  setState(file, 'waiting')
  file.row.scrollIntoView({ block: 'nearest' })
  work()
  return file
}
const addPart = (path, part) => addJob(path, { part })
const addEdit = (path, fix, now) => addJob(path, { fix, wanted: now })
const addSound = (path, mix, now) => addJob(path, { mix, wanted: now })
const addSubtitles = (path, words, way, now) => addJob(path, { words, way, wanted: now })

// "first.mp4 + 2" for a merge of three files. `now` is what was chosen for the new file.
const addMerge = (paths, now) => addJob(paths[0], { merge: paths, wanted: now })
// Once something was made, the row is about that.
function nameFile(file) {
  const made = file.out, path = made ?? file.path
  file.label.textContent = fileName(path) + (!made && file.merge ? ` + ${file.merge.length - 1}` : '')
  file.label.title = made ? (file.unsaved ? fileName(made) : made) : file.merge ? file.merge.join('\n')
    : file.movie ? [...new Set([...file.movie, ...(file.tops ?? [])].map((p) => p.path).filter(Boolean))].join('\n') : path
  const icon = made && !isText(made) ? '' : file.movie ? 'movie' : file.merge ? 'arrows-join' : ''
  if (file.face?.dataset.path === faceOf(file) && file.face.icon === icon) return
  file.face?.remove()
  file.face = makeFace(faceOf(file), icon)
  file.face.icon = icon
  file.box.after(file.face)
}

function describe(file) {
  if (file.movie) return [t('Movie'), describeState(file)].join(dot())
  if (!file.part || file.out) return describeState(file)
  // The marks keep "from - to" in this order in Arabic.
  return `\u2066${clock(file.part.start)} – ${clock(file.part.end)}\u2069${dot()}${describeState(file)}`
}

function describeState(file) {
  // Subtitles that are saved as a file do not get the format on the main screen.
  const format = file.wanted && file.way !== 'save' && nameOf(file.wanted.format)
  switch (file.state) {
    case 'ready': return t('Ready')
    case 'waiting': return [t('Waiting'), format].filter(Boolean).join(dot())
    case 'active': {
      const p = file.progress
      if (!p) return t('Starting...')
      return [
        p.again ? t('Making it smaller') : file.base ? t('Converting to {format}', { format }) : file.movie ? t('Saving') : file.part ? t('Cutting') : file.merge ? t('Merging') : file.way === 'save' ? t('Saving subtitles') : file.fix || file.mix || file.words ? t('Saving changes') : t('Converting to {format}', { format }),
        p.percent !== null && `${Math.floor(p.percent)}%`,
        p.eta !== null && t('{time} left', { time: clock(p.eta) })
      ].filter(Boolean).join(dot())
    }
    case 'done': return `${t(file.unsaved ? 'Not saved yet' : 'Saved')}${dot()}${t('{size} MB', { size: megabytes(file.bytes) })}`
    case 'failed': return t(file.error)
    case 'cancelled': return t('Cancelled')
    // The format of a movie is in the menu beside this.
    case 'stopped': return [t('Not finished'), !file.movie && format].filter(Boolean).join(dot())
  }
}

function setState(file, state) {
  file.state = state
  // What was selected is done once. After that it has to be selected again.
  if (isGoing(file)) file.picked = false
  file.progress = null
  file.bar.hidden = state !== 'active'
  file.bar.removeAttribute('value')
  if (state !== 'stopped') file.touched = false
  showFile(file)
  showList()
  return file
}

// Something made on another screen already has its format.
const canStart = (f) => ['failed', 'cancelled', 'stopped'].includes(f.state) || isUsable(f)
const canPickFormat = (f) => (!isJob(f) || f.movie || f.out) && canStart(f)

function showFormat(file) {
  file.choice.hidden = !canPickFormat(file)
  if (file.choice.hidden) return
  const same = new Option(t('{format} (as above)', { format: nameOf($('format').value) }), '')
  file.choice.replaceChildren(same, ...$('format').cloneNode(true).children)
  file.choice.value = file.format ?? ''
  file.choice.ariaLabel = t('Convert to')
}

// What the buttons look like. Their names show when pointing at them.
const BUTTON_ICONS = { Cut: 'scissors', Edit: 'crop', Sound: 'volume', Subtitles: 'badge-cc', Remove: 'x', Cancel: 'circle-x', 'Show in folder': 'folder-open', 'Try again': 'refresh', 'Start saving': 'player-play', Change: 'edit', Save: 'device-floppy' }

function showFile(file) {
  nameFile(file)
  showFormat(file)
  file.box.disabled = isGoing(file)
  file.box.ariaLabel = t('Select this file')
  file.status.textContent = describe(file)
  file.status.classList.toggle('error', file.state === 'failed')
  const buttons = [
    ...(file.state !== 'done' ? [] : file.unsaved ? [['Save', (f) => saveFiles([f])]] : [['Show in folder', show]]),
    ...(file.movie && !isGoing(file) ? [['Change', (f) => openMovie(f.movie, f, f.tops)]] : []),
    ...(file.state === 'done' && isUsable(file) ? TOOLS : []),
    ...BUTTONS[file.state]
  ]
  file.actions.replaceChildren(...buttons.map(([label, action]) => {
    const b = iconButton(BUTTON_ICONS[label], label, () => action(file))
    if (label === 'Remove') setName(b, label, file.unsaved ? 'Takes it off this list and deletes it, because it is not saved.' : 'Takes it off this list. Your files stay where they are.')
    if (label === 'Save') setName(b, label, 'Save in the folder')
    b.disabled = !!file.stop
    return b
  }))
}

// What is not saved yet is still needed.
const isOver = (f) => (f.state === 'done' && !f.unsaved) || f.state === 'cancelled'
const isGoing = (f) => f.state === 'waiting' || f.state === 'active'
function showList() {
  $('files').hidden = !files.length
  $('drop').hidden = !!files.length
  const usable = files.filter((f) => isUsable(f) && f.picked), free = files.filter((f) => !isGoing(f)), picked = free.filter((f) => f.picked)
  for (const f of files) f.box.checked = !!f.picked
  $('pickAll').disabled = !free.length
  $('pickAll').checked = !!free.length && picked.length === free.length
  $('pickAll').indeterminate = !!picked.length && picked.length < free.length
  $('dropBtn').disabled = !picked.length
  $('movieBtn').disabled = !usable.length
  $('mergeBtn').disabled = usable.length < 2
  $('saveFilesBtn').disabled = !picked.some(isUnsaved)
  const count = picked.filter(canStart).length
  $('convertBtn').textContent = t('Convert') + (count ? ` (${count})` : '')
  showChoices()
  $('stopBtn').disabled = !files.some(isGoing)
  $('clearBtn').disabled = !files.some(isOver)
  saveList()
}

function remove(file) {
  files.splice(files.indexOf(file), 1)
  file.row.remove()
  forgetFaces()
  showList()
}
// Stopping takes a moment. work() then marks the file as cancelled.
function cancel(file) {
  if (file.state !== 'active') {
    const before = file.prev
    if (before) Object.assign(file, before, { prev: null })
    return setState(file, before ? 'done' : 'cancelled')
  }
  file.stop = true
  showFile(file)
  window.api.cancel()
}
function retry(file) {
  if (!isJob(file) || file.movie) {
    const now = wanted(file.format)
    if (!now) return
    file.wanted = now
  }
  setState(file, 'waiting')
  work()
}
async function show(file) {
  const r = await window.api.showFile(file.out)
  say(r.error ?? '')
}

// ---- Keeping the list for the next time ----

let loaded = false
let saving = false
let changed = false

const KEPT = ['path', 'movie', 'tops', 'size', 'part', 'merge', 'fix', 'mix', 'words', 'way', 'wanted', 'state', 'error', 'bytes', 'out', 'unsaved', 'base', 'prev', 'picked', 'format']
// One after the other: an older list may never replace a newer one.
let keeping = Promise.resolve()
const keepNow = () => (keeping = keeping.then(() => (loaded ? window.api.saveList(files.map((f) => Object.fromEntries(KEPT.map((key) => [key, f[key]])))) : {})))

async function saveList() {
  changed = true
  if (!loaded || saving) return
  saving = true
  // At once, in case the window is closed next. What changes meanwhile is saved together, a little later.
  while (changed) {
    // Everything that is done in one go is on the list by then.
    await null
    changed = false
    const r = await keepNow()
    if (r.error) say(r.error)
    await new Promise((done) => setTimeout(done, 300))
  }
  saving = false
}

// What was not finished does not go on by itself.
async function loadList() {
  for (let { state, gone, saved, file: made, ...known } of (await window.api.loadList()).value ?? []) {
    if (typeof known.path !== 'string' || !BUTTONS[state]) continue
    // Until 0.17.0, what was made was always in the folder.
    if (state === 'done') known.out ??= made
    // It was being converted again. What it was before is still there.
    if (isGoing({ state }) && known.prev) {
      state = 'done'
      Object.assign(known, known.prev)
    }
    known.prev = null
    // It was saved, and then deleted or moved.
    if (state === 'done' && gone && !known.unsaved) continue
    if (state === 'done' && (gone || !known.out)) {
      state = isJob(known) ? 'stopped' : 'ready'
      known.out = known.base = null
      known.unsaved = false
    }
    const file = Object.assign(newFile(known.path), known)
    // What was still to be done is selected, so that one press of Convert goes on with it.
    file.picked ||= isGoing({ state }) || (state === 'ready' && file.picked === undefined)
    if (![...$('format').options].some((o) => o.value === file.format)) file.format = ''
    setState(file, !isGoing({ state }) ? state : isJob(file) ? 'stopped' : 'ready')
  }
  loaded = true
}

// ---- Converting ----

async function work() {
  if (running) return
  running = true
  const saved = [], failed = []
  let file
  while (await savingNow, (file = files.find((f) => f.state === 'waiting'))) {
    setState(file, 'active')
    // The save folder may have been deleted or unplugged. The app then uses Videos, so show that.
    showFolder(await window.api.folder())
    const r = file.stop ? { cancelled: true } : await (file.base ? window.api.convert(file.base, file.wanted) : file.movie ? window.api.movie(file.movie, await readyTops(file), readySongs(file), file.wanted) : file.part ? window.api.cut(file.path, file.part) : file.merge ? window.api.merge(file.merge, file.wanted) : file.fix ? window.api.edit(file.path, file.fix, file.wanted) : file.mix ? window.api.sound(file.path, file.mix, file.wanted) : file.words ? window.api.subtitle(file.path, file.words, file.way, file.wanted) : window.api.convert(file.path, file.wanted))
    file.stop = false
    const before = file.prev
    file.prev = null
    // What it was before is still there.
    if (before && !r.value) {
      Object.assign(file, before)
      setState(file, 'done')
      if (r.error && !r.cancelled) {
        failed.push(file)
        say(r.error)
      }
    } else if (r.cancelled) setState(file, 'cancelled')
    else if (r.error) {
      file.error = r.error
      failed.push(file)
      setState(file, 'failed')
    } else {
      const old = faceOf(file)
      file.out = r.value.file
      file.bytes = r.value.bytes
      file.unsaved = true
      // Converted, it is still the same video.
      if ((before || !isJob(file)) && !isText(file.out) && !knownPaths().has(old)) {
        // From video to sound, or back to video, it looks different.
        if (isVideo(file.wanted.format) !== looksOf.get(old)?.video) looksOf.delete(old)
        keepFace(old, file.out)
      }
      saved.push(file)
      setState(file, 'done')
    }
  }
  running = false
  tell(saved, failed)
}

// A notification, only when the user is looking at something else.
function tell(saved, failed) {
  if (document.hasFocus() || !(saved.length + failed.length)) return
  if (saved.length + failed.length === 1) {
    return window.api.notify(t(saved.length ? 'Finished' : 'Not successful'), (saved[0] ?? failed[0]).label.textContent)
  }
  window.api.notify(t('All files are finished'), [
    saved.length && t('{count} finished', { count: saved.length }),
    failed.length && t('{count} not successful', { count: failed.length })
  ].filter(Boolean).join(dot()))
}

window.api.onProgress((p) => {
  const file = files.find((f) => f.state === 'active')
  if (!file) return
  // Cancel was pressed just before the conversion itself began.
  if (file.stop) return window.api.cancel()
  file.progress = p
  if (p.percent === null) file.bar.removeAttribute('value')
  else file.bar.value = p.percent
  file.status.textContent = describe(file)
})

$('convertBtn').addEventListener('click', () => {
  const chosen = files.filter((f) => f.picked && canStart(f))
  if (!chosen.length) return say(files.some(canStart) ? 'Select the files to convert first.' : 'Add files first.')
  if (!wanted()) return
  for (const file of chosen) {
    if (!isJob(file) || file.movie || file.out) file.wanted = wanted(file.format)
    if (file.state === 'done') {
      file.prev = { out: file.out, bytes: file.bytes, unsaved: file.unsaved }
      // A movie is made again from its parts, and a file is converted from the first one, so nothing gets worse each time.
      if (isJob(file) && !file.movie) file.base ??= file.out
    }
    setState(file, 'waiting')
  }
  work()
})
$('pickAll').addEventListener('change', () => {
  for (const file of files) if (!isGoing(file)) file.picked = $('pickAll').checked
  say('')
  showList()
})
$('dropBtn').addEventListener('click', () => removeFiles(files.filter((f) => f.picked && !isGoing(f))))
$('stopBtn').addEventListener('click', () => files.filter(isGoing).forEach(cancel))
$('clearBtn').addEventListener('click', () => files.filter(isOver).forEach(remove))

const addFiles = async () => {
  const r = await window.api.chooseFiles()
  if (r.error) say(r.error)
  else if (r.value.length) add(r.value)
}
$('addBtn').addEventListener('click', addFiles)
$('drop').addEventListener('click', addFiles)
window.api.onDrag((over) => document.body.classList.toggle('over', over), (paths) => {
  if (!$('home').hidden) add(paths)
  else if (!$('movie').hidden) {
    // Sounds play along with a picture. A movie without any picture is made of them.
    const isSoundFile = movie.size && /\.(mp3|m4a|wav|flac|aac|ogg|opus|wma|aiff?|ac3|amr|mka|m4b|dts)$/i.test(paths[0])
    ;(isSoundFile ? addSong : /\.(png|jpe?g|webp|bmp)$/i.test(paths[0]) ? addPicture : addToMovie)(paths[0])
  }
})

// ---- The bottom bar and the choices that are kept ----

function showFolder(r) {
  if (r.error) say(r.error)
  else $('folder').textContent = $('folder').title = r.value
}
$('folderBtn').addEventListener('click', async () => showFolder(await window.api.chooseFolder()))
$('openBtn').addEventListener('click', async () => {
  const r = await window.api.openFolder()
  if (r.error) say(r.error)
})

// ---- New versions ----

let newer = null
function showNews() {
  $('news').hidden = !newer
  $('newsText').textContent = newer ? t('MMBasicStudio {version} is available.', { version: newer }) : ''
}
function isNewer(a, b) {
  const [x, y] = [a, b].map((v) => v.split('.').map(Number))
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] > y[i]
  return false
}
// Says nothing when it does not work: being offline is no reason to bother anyone.
async function checkVersion(current) {
  try {
    const r = await fetch('https://api.github.com/repos/AkhBusiness/MMBasicStudio/releases/latest', { cache: 'no-store' })
    const latest = r.ok && /^v?(\d+\.\d+\.\d+)$/.exec((await r.json()).tag_name)?.[1]
    if (latest && isNewer(latest, current)) newer = latest
  } catch { return }
  showNews()
}
$('getBtn').addEventListener('click', async () => {
  const r = await window.api.openRelease()
  if (r.error) say(r.error)
})
$('laterBtn').addEventListener('click', () => { newer = null; showNews() })

// Loading the page again would lose track of what is running, so the keys and the menu for it are off.
addEventListener('keydown', (e) => {
  if (e.key === 'F5' || (e.ctrlKey && e.code === 'KeyR')) e.preventDefault()
})
addEventListener('contextmenu', (e) => {
  if (!e.target.closest('input[type=text], textarea') && !String(getSelection())) e.preventDefault()
})

function setLanguage(code) {
  language = code
  translatePage()
  $('message').textContent = t(message)
  showChoices()
  showCut()
  showEdit()
  showSound()
  showSubs()
  showMerge()
  showMovie()
  showTitle()
  showNews()
  files.forEach(showFile)
  showList()
}
async function keep(key, value) {
  const r = await window.api.setSetting(key, value)
  if (r.error) say(r.error)
}
$('languageBtn').addEventListener('click', () => {
  setLanguage(language === 'ar' ? 'en' : 'ar')
  keep('language', language)
})
for (const key of CHOICES) $(key).addEventListener('change', () => { showChoices(); files.forEach(showFormat); keep(key, $(key).value) })
$('fit').addEventListener('input', showChoices)

async function start() {
  const { language: known, version, hidden, lasting: lasts, ...rest } = (await window.api.settings()).value ?? {}
  for (const key of CHOICES) if ([...$(key).options].some((o) => o.value === rest[key])) $(key).value = rest[key]
  for (const name of hidden?.split(',').filter(Boolean) ?? []) hiddenPanels.add(name)
  showPanels()
  listStays = !!lasts
  // The first time, follow Windows.
  setLanguage(known ?? (navigator.language.startsWith('ar') ? 'ar' : 'en'))
  showFolder(await window.api.folder())
  await loadList()
  if (version) checkVersion(version)
}
// The other screens have to be there first.
addEventListener('DOMContentLoaded', start)
