// The movie screen: parts of several videos in one row, played as one, and saved once.
// The buttons work on the part that is shown, so there is nothing to select first.
let movie = null // { looks: { path: details }, parts: [{ path, start, end }], now, at, wanted, own, row, undo, redo, changed }

const lengthOf = (part) => part.end - part.start
const lasting = (parts) => parts.reduce((sum, p) => sum + lengthOf(p), 0)
const beginOf = (i) => lasting(movie.parts.slice(0, i))
const lookOf = (part) => movie.looks[part.path]
const fileName = (path) => path.split(/[\\/]/).pop()

// What is seen between two moments. Crumbs shorter than a picture are left out.
function partsBetween(parts, from, to) {
  const out = []
  let begin = 0
  for (const part of parts) {
    const length = lengthOf(part)
    const start = Math.max(from - begin, 0), end = Math.min(to - begin, length)
    if (start <= 0 && end >= length) out.push(part)
    else if (end - start > 0.03) out.push({ ...part, start: part.start + start, end: part.start + end })
    begin += length
  }
  return out
}

function sayMovie(text) {
  $('movieMessage').textContent = t(($('movieMessage').dataset.text = text))
  $('movieMessage').hidden = !text
}

// ---- Opening and closing ----

async function openMovie(parts, row) {
  const now = wanted(row?.format)
  if (!now) return
  const looks = {}
  for (const path of new Set(parts.map((p) => p.path))) {
    if (!(looks[path] = await lookAt(path))) return
    looks[path].plays = true
  }
  parts = parts.map((p) => ({ path: p.path, start: p.start ?? 0, end: p.end ?? looks[p.path].duration }))
  // A finished movie stays as it is. Changing it makes another one.
  movie = { looks, parts, now: 0, at: 0, wanted: now, own: row?.format, row: row && canStart(row) ? row : null, undo: [], redo: [] }
  $('home').hidden = true
  $('movie').hidden = false
  sayMovie('')
  showMovie()
  goTo(0)
  $('moviePlayBtn').focus()
}

function closeMovie() {
  stop()
  movie = null
  for (const el of screens) {
    el.part = el.path = null
    el.removeAttribute('src')
    el.load()
  }
  for (const url of pictures.values()) if (url) URL.revokeObjectURL(url)
  pictures.clear()
  $('movie').hidden = true
  $('home').hidden = false
}

// A movie that was changed is on the list at once, so that it is not lost when the app is closed.
function keepMovie() {
  const { parts, row, wanted: now, own } = movie
  if (!row) movie.row = setState(Object.assign(newFile(parts[0].path), { movie: parts, wanted: now, format: own }), 'stopped')
  else {
    Object.assign(row, { movie: parts, path: parts[0].path })
    nameMovie(row)
    if (row.state !== 'stopped') setState(row, 'stopped')
    saveList()
  }
}

// ---- Changing the row of parts ----

function changeParts(parts, at) {
  stop()
  movie.undo.push({ parts: movie.parts, at: movie.at })
  movie.redo = []
  useParts(parts, at)
}
function useParts(parts, at) {
  movie.parts = parts
  sayMovie('')
  keepMovie()
  showMovie()
  goTo(at)
}
function back(from, to) {
  if (!movie[from].length) return
  stop()
  const last = movie[from].pop()
  movie[to].push({ parts: movie.parts, at: movie.at })
  useParts(last.parts, last.at)
}

function split() {
  const { parts, at } = movie
  const next = [...partsBetween(parts, 0, at), ...partsBetween(parts, at, Infinity)]
  if (next.length === parts.length) return sayMovie('A part begins or ends here already. Go to the place first.')
  changeParts(next, at)
}
function dropPart() {
  const { parts, now } = movie
  const begin = beginOf(now)
  changeParts(parts.filter((_, i) => i !== now), begin)
}
function movePart(by) {
  const { parts, now, at } = movie
  const into = at - beginOf(now)
  const next = [...parts]
  next.splice(now + by, 0, ...next.splice(now, 1))
  changeParts(next, lasting(next.slice(0, now + by)) + into)
}

// Choosing the start and the end is done on the cut screen.
function changePart() {
  stop()
  const { parts, now } = movie
  const part = parts[now]
  showCutScreen(lookOf(part), {
    start: part.start, end: part.end, save: 'Done',
    done: ({ start, end }) => changeParts(parts.map((p, i) => (i === now ? { ...p, start, end } : p)), beginOf(now))
  })
}
async function addToMovie(path) {
  if (!movie || $('movie').hidden) return
  stop()
  if (!path) {
    const r = await window.api.chooseSound()
    if (r.error) return sayMovie(r.error)
    path = r.value
  }
  if (!path || !movie) return
  const look = movie.looks[path] ?? (await lookAt(path))
  if (!movie) return
  if (!look) return sayMovie(message)
  movie.looks[path] ??= { ...look, plays: true }
  const { parts, at } = movie
  showCutScreen(look, {
    start: 0, end: look.duration, save: 'Put it in', at,
    done: ({ start, end }, cover) => {
      const part = { path, start, end }
      changeParts([...partsBetween(parts, 0, at), part, ...partsBetween(parts, cover ? at + lengthOf(part) : at, Infinity)], at)
    }
  })
}

// ---- Playing the parts as one video ----

// Two players take turns: one plays, and the other already waits at the start of the next part.
const screens = [$('movieA'), $('movieB')]
let front = 0
let playing = false
let ticked = 0

function cue(el, part, at) {
  el.part = part
  if (el.path !== part.path) {
    el.path = part.path
    el.src = window.api.playable(part.path)
  }
  el.currentTime = at
}
function prepareNext() {
  const next = movie.parts[movie.now + 1]
  if (next && lookOf(next).plays && !goesOn(next)) cue(screens[1 - front], next, next.start)
}
// Whether this part only goes on where the one before it ended.
function goesOn(next) {
  const part = movie.parts[movie.now]
  return next.path === part.path && Math.abs(next.start - part.end) < 0.02
}

function goTo(at) {
  const total = lasting(movie.parts)
  movie.at = Math.min(Math.max(at, 0), total)
  let i = 0, begin = 0
  while (i < movie.parts.length - 1 && begin + lengthOf(movie.parts[i]) <= movie.at + 0.001) begin += lengthOf(movie.parts[i++])
  movie.now = i
  const part = movie.parts[i]
  if (lookOf(part).plays) cue(screens[front], part, Math.min(part.start + movie.at - begin, part.end - 0.01))
  if (playing) runPlayers()
  showPicture()
  showPlace()
}

function runPlayers() {
  const part = movie.parts[movie.now]
  playing = true
  ticked = performance.now()
  screens[1 - front].pause()
  if (lookOf(part).plays) screens[front].play().catch(() => {})
  else screens[front].pause()
  prepareNext()
}
function play() {
  if (movie.at >= lasting(movie.parts) - 0.05) goTo(0)
  runPlayers()
  showPlace()
  requestAnimationFrame(tick)
}
function stop() {
  playing = false
  for (const el of screens) el.pause()
  if (movie) showPlace()
}

function tick() {
  if (!playing || !movie) return
  const part = movie.parts[movie.now], el = screens[front], time = performance.now()
  let into
  if (!lookOf(part).plays) into = movie.at - beginOf(movie.now) + (time - ticked) / 1000
  else if (el.seeking) into = movie.at - beginOf(movie.now)
  else into = el.ended ? Infinity : el.currentTime - part.start
  ticked = time
  if (into >= lengthOf(part) - 0.005) nextPart()
  else {
    movie.at = beginOf(movie.now) + Math.max(into, 0)
    if (!lookOf(part).plays) showPicture()
    showPlace()
  }
  requestAnimationFrame(tick)
}
function nextPart() {
  const next = movie.parts[movie.now + 1]
  if (!next) {
    movie.at = lasting(movie.parts)
    return stop()
  }
  const same = goesOn(next) && !screens[front].ended
  movie.now++
  movie.at = beginOf(movie.now)
  if (!same && lookOf(next).plays) {
    front = 1 - front
    if (screens[front].part !== next) cue(screens[front], next, next.start)
  }
  if (same) prepareNext()
  else runPlayers()
  showPicture()
  showPlace()
}

for (const el of screens) {
  const cannot = () => {
    if (!movie || !el.path || !movie.looks[el.path].plays) return
    movie.looks[el.path].plays = false
    showMovie()
    goTo(movie.at)
  }
  el.addEventListener('error', () => { if (el.hasAttribute('src')) cannot() })
  // Only the sound of this video can be played.
  el.addEventListener('loadedmetadata', () => { if (movie && el.path && movie.looks[el.path].video && !el.videoWidth) cannot() })
}
// Without a picture on the screen nothing tells where a part ends, and it would play too far.
document.addEventListener('visibilitychange', () => { if (document.hidden && movie && playing) stop() })

// Shows the player of this part, or a still picture for videos that the page cannot play.
let making = false
async function showPicture() {
  const part = movie.parts[movie.now], look = lookOf(part)
  screens.forEach((el, i) => { el.hidden = !(look.plays && look.video && i === front) })
  $('movieStill').hidden = look.plays || !look.video
  if ($('movieStill').hidden || making) return
  making = true
  let done
  while (movie) {
    const now = movie.parts[movie.now]
    if (lookOf(now).plays || !lookOf(now).video) break
    const at = Math.min(now.start + movie.at - beginOf(movie.now), lookOf(now).duration - 0.2)
    const key = `${now.path} ${at.toFixed(2)}`
    if (done === key) break
    done = key
    const r = await window.api.still(now.path, Math.max(at, 0))
    if (!r.error) {
      const old = $('movieStill').src
      $('movieStill').src = URL.createObjectURL(new Blob([r.value], { type: 'image/jpeg' }))
      if (old) URL.revokeObjectURL(old)
    }
  }
  making = false
}

// ---- What is on the screen ----

// The first picture of every part, by file and place.
const pictures = new Map()
const pictureKey = (part) => `${part.path} ${part.start.toFixed(2)}`
let drawing = false
async function drawPictures() {
  if (drawing) return
  drawing = true
  let part
  while (movie && (part = movie.parts.find((p) => lookOf(p).video && !pictures.has(pictureKey(p))))) {
    const key = pictureKey(part), { path } = part
    pictures.set(key, null)
    const r = await window.api.still(path, Math.min(part.start, Math.max(0, lookOf(part).duration - 0.2)))
    if (r.error || !movie) continue
    pictures.set(key, URL.createObjectURL(new Blob([r.value], { type: 'image/jpeg' })))
    showPictures()
  }
  drawing = false
}
function showPictures() {
  movie.parts.forEach((part, i) => {
    const url = pictures.get(pictureKey(part)), img = $('strip').children[i]?.querySelector('img')
    if (img && url && img.src !== url) img.src = url
    if (img) img.hidden = !url
  })
}

// Everything that only changes with the parts or the language.
function showMovie() {
  if (!movie) return
  const { parts, looks, wanted: now } = movie
  $('strip').replaceChildren(...parts.map((part, i) => {
    const make = (tag, className, text = '') => Object.assign(document.createElement(tag), { className, textContent: text })
    const b = make('button', 'part')
    b.type = 'button'
    // Longer parts are wider, but every part can be seen and clicked.
    b.style.flexGrow = Math.max(1, lengthOf(part))
    const img = make('img', '')
    img.alt = ''
    img.hidden = true
    const name = make('span', 'partName', fileName(part.path))
    name.dir = 'auto'
    b.append(img, name, make('span', 'partTime', clock(lengthOf(part))), make('i', ''))
    b.title = `${fileName(part.path)}\n${exactClock(part.start)} – ${exactClock(part.end)}`
    b.addEventListener('click', () => goTo(beginOf(i)))
    return b
  }))
  const all = Object.keys(looks).filter((path) => parts.some((p) => p.path === path)).map((path) => looks[path])
  $('movieNote').hidden = all.every((l) => l.plays)
  $('movieNote').textContent = t('Some of these videos cannot be played here, so you see still pictures without sound. They are saved normally.')
  $('movieLength').textContent = t('Length: {time}', { time: clock(lasting(parts)) })
  $('movieFormat').textContent = t('It will be saved as {format}. You can change this on the main screen.', { format: nameOf(now.format) })
  $('movieSeek').max = lasting(parts)
  $('undoBtn').disabled = !movie.undo.length
  $('redoBtn').disabled = !movie.redo.length
  $('dropPartBtn').disabled = parts.length < 2
  if ($('movieMessage').dataset.text) sayMovie($('movieMessage').dataset.text)
  showPictures()
  drawPictures()
  showPlace()
}

let seen = null
function showPlace() {
  const { parts, now, at } = movie
  $('moviePlayBtn').textContent = t(playing ? 'Pause' : 'Play')
  $('movieSeek').value = at
  $('movieSeek').ariaValueText = exactClock(at)
  $('movieNow').textContent = `${exactClock(at)} / ${exactClock(lasting(parts))}`
  $('earlierBtn').disabled = now === 0
  $('laterPartBtn').disabled = now === parts.length - 1
  ;[...$('strip').children].forEach((b, i) => {
    b.ariaPressed = String(i === now)
    b.lastChild.hidden = i !== now
    if (i === now) b.lastChild.style.left = `${Math.min(100, ((at - beginOf(now)) / lengthOf(parts[now])) * 100)}%`
  })
  const b = $('strip').children[now]
  if (b && b !== seen) b.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  seen = b
}

// ---- The buttons ----

$('movieBtn').addEventListener('click', () => {
  say('')
  openMovie(files.filter((f) => f.state === 'ready' && f.picked).map((f) => ({ path: f.path })))
})
$('movieBackBtn').addEventListener('click', closeMovie)
$('moviePlayBtn').addEventListener('click', () => (playing ? stop() : play()))
$('movieSeek').addEventListener('input', () => goTo(Number($('movieSeek').value)))
$('splitBtn').addEventListener('click', split)
$('dropPartBtn').addEventListener('click', dropPart)
$('earlierBtn').addEventListener('click', () => movePart(-1))
$('laterPartBtn').addEventListener('click', () => movePart(1))
$('changePartBtn').addEventListener('click', changePart)
$('addPartBtn').addEventListener('click', () => addToMovie())
$('undoBtn').addEventListener('click', () => back('undo', 'redo'))
$('redoBtn').addEventListener('click', () => back('redo', 'undo'))
addEventListener('keydown', (e) => {
  if (!movie || $('movie').hidden || !e.ctrlKey) return
  if (e.code === 'KeyZ') back(...(e.shiftKey ? ['redo', 'undo'] : ['undo', 'redo']))
  else if (e.code === 'KeyY') back('redo', 'undo')
  else return
  e.preventDefault()
})
$('movieSaveBtn').addEventListener('click', () => {
  const { parts, wanted: now, own, looks, row } = movie
  if (isVideo(now.format) && !parts.some((p) => looks[p.path].video)) return sayMovie('None of these files has video. Choose an audio format.')
  if (!isVideo(now.format) && parts.some((p) => !looks[p.path].sound)) return sayMovie('One of these files has no sound.')
  closeMovie()
  if (!row) return addJob(parts[0].path, { movie: parts, wanted: now, format: own })
  Object.assign(row, { movie: parts, wanted: now })
  setState(row, 'waiting')
  row.row.scrollIntoView({ block: 'nearest' })
  work()
})
