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
const nameOf = (format) => (format === 'webm' ? 'WebM' : format.toUpperCase())

// ---- The list ----

// States: ready, waiting, active, done, failed, cancelled
const BUTTONS = {
  ready: [['Remove', remove]],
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
    if (files.some((f) => f.path === path && ['ready', 'waiting', 'active'].includes(f.state))) continue
    const make = (tag, className) => Object.assign(document.createElement(tag), { className })
    const file = { path, row: make('li', 'item'), label: make('span', 'name'), status: make('span', 'state muted'), actions: make('div', 'actions'), bar: make('progress', '') }
    file.label.dir = 'auto'
    file.label.textContent = path.split(/[\\/]/).pop()
    file.label.title = path
    file.bar.max = 100
    file.row.append(file.label, file.status, file.actions, file.bar)
    files.push(file)
    $('items').append(file.row)
    setState(file, 'ready')
  }
}

function describe(file) {
  const format = file.format && nameOf(file.format)
  switch (file.state) {
    case 'ready': return t('Ready')
    case 'waiting': return `${t('Waiting')} · ${format}`
    case 'active': {
      const p = file.progress
      if (!p) return t('Starting...')
      return [
        t('Converting to {format}', { format }),
        p.percent !== null && `${Math.floor(p.percent)}%`,
        p.eta !== null && t('{time} left', { time: clock(p.eta) })
      ].filter(Boolean).join(' · ')
    }
    case 'done': return t('Saved as {format}', { format })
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
  file.format = $('format').value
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
    const r = file.stop ? { cancelled: true } : await window.api.convert(file.path, file.format)
    file.stop = false
    if (r.cancelled) setState(file, 'cancelled')
    else if (r.error) {
      file.error = r.error
      setState(file, 'failed')
    } else {
      file.saved = r.value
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
  say('')
  for (const file of ready) {
    file.format = $('format').value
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
window.api.onDrag((over) => $('drop').classList.toggle('over', over), add)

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
$('format').addEventListener('change', () => keep('format', $('format').value))

async function start() {
  const { language: known, format } = (await window.api.settings()).value ?? {}
  // The first time, follow Windows.
  setLanguage(known ?? (navigator.language.startsWith('ar') ? 'ar' : 'en'))
  if ([...$('format').options].some((o) => o.value === format)) $('format').value = format
  showFolder(await window.api.folder())
}
start()
