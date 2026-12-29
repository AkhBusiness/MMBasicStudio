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
const isVideo = () => VIDEO.includes($('format').value)
const isGif = () => $('format').value === 'gif'
const isExact = () => ['wav', 'flac'].includes($('format').value)

// Arabic digits work too.
const plainNumber = (text) => text.trim().replace(/[٠-٩]/g, (d) => '٠١٢٣٤٥٦٧٨٩'.indexOf(d)).replace(/[,٫]/, '.')

// The size limit as a number, null when there is none, or NaN when it makes no sense.
function limit() {
  const text = plainNumber($('fit').value)
  if (!text || isExact()) return null
  return /^\d*\.?\d+$/.test(text) && Number(text) > 0 ? Number(text) : NaN
}

// WAV and FLAC keep the sound exactly, so there is nothing to choose for them.
function showChoices() {
  $('qualityRow').hidden = $('heightRow').hidden = !isVideo()
  $('soundRow').hidden = isExact() || isGif()
  $('fitRow').hidden = isExact()
  const limited = limit() !== null
  // A limit makes a GIF smaller in size only. Its quality can still be chosen.
  $('quality').disabled = limited && isVideo() && !isGif()
  $('hint').textContent = [
    $('format').value === 'hevc' && t('About half the size of a normal MP4. It takes longer to make, and some older devices cannot play it.'),
    isGif() && t('A GIF has no sound, and its file gets large. Use it for short videos, with a small picture size.'),
    limited && isVideo() && t(isGif() ? 'The picture is made smaller to fit this size.' : 'The quality is chosen to fit this size. The picture is made smaller if needed.')
  ].filter(Boolean).join(' ')
}

// What is chosen now, or null after saying what is wrong with it.
function wanted() {
  const fit = limit()
  if (Number.isNaN(fit)) {
    say('Type a size in MB, such as 25.')
    $('fit').focus()
    return null
  }
  say('')
  return { format: $('format').value, quality: $('quality').value, height: Number($('height').value) || null, sound: $('sound').value, fit }
}

// In Arabic, an invisible mark keeps the parts in reading order around names such as MP4.
const dot = () => (language === 'ar' ? ' \u200f· ' : ' · ')

// ---- The list ----

// States: ready, waiting, active, done, failed, cancelled
const BUTTONS = {
  ready: [['Cut', (file) => openCut(file.path)], ['Edit', (file) => openEdit(file.path)], ['Sound', (file) => openSound(file.path)], ['Subtitles', (file) => openSubs(file.path)], ['Remove', remove]],
  waiting: [['Remove', remove]],
  active: [['Cancel', cancel]],
  done: [['Show in folder', show], ['Remove', remove]],
  failed: [['Try again', retry], ['Remove', remove]],
  cancelled: [['Try again', retry], ['Remove', remove]]
}

function add(paths) {
  say('')
  for (const path of paths) {
    // A file that is still to be converted is not added twice.
    if (files.some((f) => f.path === path && !isJob(f) && ['ready', 'waiting', 'active'].includes(f.state))) continue
    setState(newFile(path), 'ready')
  }
}

function newFile(path) {
  const make = (tag, className) => Object.assign(document.createElement(tag), { className })
  const file = { path, row: make('li', 'item'), label: make('span', 'name'), status: make('span', 'state muted'), actions: make('div', 'actions'), bar: make('progress', '') }
  file.label.dir = 'auto'
  file.label.textContent = path.split(/[\\/]/).pop()
  file.label.title = path
  file.bar.max = 100
  file.row.append(file.label, file.status, file.actions, file.bar)
  files.push(file)
  $('items').append(file.row)
  return file
}

// Something made on another screen. These do not follow what is chosen on the main one.
const isJob = (file) => file.part || file.merge || file.fix || file.mix || file.words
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
function addMerge(paths, now) {
  const file = addJob(paths[0], { merge: paths, wanted: now })
  file.label.textContent += ` + ${paths.length - 1}`
  file.label.title = paths.join('\n')
}

function describe(file) {
  if (!file.part) return describeState(file)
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
        p.again ? t('Making it smaller') : file.part ? t('Cutting') : file.merge ? t('Merging') : file.way === 'save' ? t('Saving subtitles') : file.fix || file.mix || file.words ? t('Saving changes') : t('Converting to {format}', { format }),
        p.percent !== null && `${Math.floor(p.percent)}%`,
        p.eta !== null && t('{time} left', { time: clock(p.eta) })
      ].filter(Boolean).join(dot())
    }
    case 'done': return `${file.part || !format ? t('Saved') : t('Saved as {format}', { format })}${dot()}${t('{size} MB', { size: megabytes(file.bytes) })}`
    case 'failed': return t(file.error)
    case 'cancelled': return t('Cancelled')
  }
}

function setState(file, state) {
  file.state = state
  file.progress = null
  file.bar.hidden = state !== 'active'
  file.bar.removeAttribute('value')
  showFile(file)
  showList()
}

function showFile(file) {
  file.status.textContent = describe(file)
  file.status.classList.toggle('error', file.state === 'failed')
  file.actions.replaceChildren(...BUTTONS[file.state].map(([label, action]) => {
    const b = document.createElement('button')
    b.textContent = t(label)
    if (label === 'Remove') b.title = t('Takes it off this list. Your files stay where they are.')
    b.disabled = !!file.stop
    b.addEventListener('click', () => action(file))
    return b
  }))
}

const isOver = (f) => f.state === 'done' || f.state === 'cancelled'
const isGoing = (f) => f.state === 'waiting' || f.state === 'active'
function showList() {
  $('files').hidden = !files.length
  $('mergeBtn').hidden = files.filter((f) => f.state === 'ready').length < 2
  $('stopBtn').hidden = files.filter(isGoing).length < 2
  $('clearBtn').hidden = !files.some(isOver)
}

function remove(file) {
  files.splice(files.indexOf(file), 1)
  file.row.remove()
  showList()
}
// Stopping takes a moment. work() then marks the file as cancelled.
function cancel(file) {
  if (file.state !== 'active') return setState(file, 'cancelled')
  file.stop = true
  showFile(file)
  window.api.cancel()
}
function retry(file) {
  if (!isJob(file)) {
    const now = wanted()
    if (!now) return
    file.wanted = now
  }
  setState(file, 'waiting')
  work()
}
async function show(file) {
  const r = await window.api.showFile(file.saved)
  say(r.error ?? '')
}

// ---- Converting ----

async function work() {
  if (running) return
  running = true
  let file
  while ((file = files.find((f) => f.state === 'waiting'))) {
    setState(file, 'active')
    // The save folder may have been deleted or unplugged. The app then uses Videos, so show that.
    showFolder(await window.api.folder())
    const r = file.stop ? { cancelled: true } : await (file.part ? window.api.cut(file.path, file.part) : file.merge ? window.api.merge(file.merge, file.wanted) : file.fix ? window.api.edit(file.path, file.fix, file.wanted) : file.mix ? window.api.sound(file.path, file.mix, file.wanted) : file.words ? window.api.subtitle(file.path, file.words, file.way, file.wanted) : window.api.convert(file.path, file.wanted))
    file.stop = false
    if (r.cancelled) setState(file, 'cancelled')
    else if (r.error) {
      file.error = r.error
      setState(file, 'failed')
    } else {
      file.saved = r.value.id
      file.bytes = r.value.bytes
      setState(file, 'done')
    }
  }
  running = false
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
  const ready = files.filter((f) => f.state === 'ready')
  if (!ready.length) return say('Add files first.')
  const now = wanted()
  if (!now) return
  for (const file of ready) {
    file.wanted = now
    setState(file, 'waiting')
  }
  work()
})
$('stopBtn').addEventListener('click', () => files.filter(isGoing).forEach(cancel))
$('clearBtn').addEventListener('click', () => files.filter(isOver).forEach(remove))

$('addBtn').addEventListener('click', async () => {
  const r = await window.api.chooseFiles()
  if (r.error) say(r.error)
  else if (r.value.length) add(r.value)
})
window.api.onDrag((over) => $('drop').classList.toggle('over', over), (paths) => { if (!$('home').hidden) add(paths) })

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

function setLanguage(code) {
  language = $('language').value = code
  translatePage()
  $('message').textContent = t(message)
  showChoices()
  showCut()
  showEdit()
  showSound()
  showSubs()
  showMerge()
  files.forEach(showFile)
}
async function keep(key, value) {
  const r = await window.api.setSetting(key, value)
  if (r.error) say(r.error)
}
$('language').addEventListener('change', () => {
  setLanguage($('language').value)
  keep('language', language)
})
for (const key of CHOICES) $(key).addEventListener('change', () => { showChoices(); keep(key, $(key).value) })
$('fit').addEventListener('input', showChoices)

async function start() {
  const { language: known, ...rest } = (await window.api.settings()).value ?? {}
  for (const key of CHOICES) if ([...$(key).options].some((o) => o.value === rest[key])) $(key).value = rest[key]
  // The first time, follow Windows.
  setLanguage(known ?? (navigator.language.startsWith('ar') ? 'ar' : 'en'))
  showFolder(await window.api.folder())
}
// The other screens have to be there first.
addEventListener('DOMContentLoaded', start)
