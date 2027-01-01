// The movie screen: parts of several videos in one row, played as one, and saved once.
// The buttons work on the part that is shown, so there is nothing to select first.
let movie = null // { looks and songs: { path: details }, parts: [{ path or black, start, end }], tops, top, size, now, at, wanted, own, row, undo, redo, step }

const lengthOf = (part) => part.end - part.start
const lasting = (parts) => parts.reduce((sum, p) => sum + lengthOf(p), 0)
const beginOf = (i) => lasting(movie.parts.slice(0, i))
// A black part is only counted through.
const BLACK = { plays: false, video: false, sound: true, duration: Infinity }
const lookOf = (part) => (part.black ? BLACK : movie.looks[part.path])
const timesOf = (part) => `${exactClock(part.start)} – ${exactClock(part.end)}  (${exactClock(part.end - part.start)})`

// What is seen between two moments. Crumbs shorter than a picture are left out.
function partsBetween(parts, from, to) {
  const out = []
  let begin = 0
  for (const part of parts) {
    const length = lengthOf(part)
    const start = Math.max(from - begin, 0), end = Math.min(to - begin, length)
    if (start <= 0 && end >= length) out.push(part)
    else if (end - start > 0.03) {
      const piece = part.reverse ? { ...part, start: part.end - end, end: part.end - start } : { ...part, start: part.start + start, end: part.start + end }
      // Only the beginning fades.
      if (start > 0) delete piece.fade
      out.push(piece)
    }
    begin += length
  }
  return out
}

function sayMovie(text, good = false) {
  $('movieMessage').classList.toggle('error', !good)
  $('movieMessage').textContent = t(($('movieMessage').dataset.text = text))
  $('movieMessage').hidden = !text
}

// ---- Opening and closing ----

async function openMovie(parts, row, tops = []) {
  const now = wanted(row?.format)
  if (!now) return
  const looks = {}
  for (const path of new Set([...parts, ...tops.filter((top) => top.kind === 'video')].map((p) => p.path).filter(Boolean))) {
    if (!(looks[path] = await lookAt(path))) return
    looks[path].plays = true
  }
  for (const { path } of tops.filter((top) => top.kind === 'picture')) {
    const r = await window.api.picture(path)
    if (r.error) return say(r.error)
  }
  const songs = {}
  for (const { path } of tops.filter(isSong)) if (!(songs[path] ??= await lookAt(path))) return
  parts = parts.map((p) => ({ ...p, start: p.start ?? 0, end: p.end ?? looks[p.path].duration }))
  // A finished movie stays as it is. Changing it makes another one.
  zoom = 1
  movie = { looks, songs, parts, tops, scale: 0, top: null, size: sizeOfMovie(parts, looks), now: 0, at: 0, wanted: now, own: row?.format, row: row && row.state !== 'done' ? row : null, undo: [], redo: [] }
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
  for (const { el, inner } of topViews.values()) {
    el.remove()
    if (inner.tagName === 'VIDEO') inner.removeAttribute('src')
  }
  topViews.clear()
  dropPlayers()
  seen = null
  $('movie').hidden = true
  $('home').hidden = false
  forgetFaces()
}

// A movie that was changed is on the list at once, so that it is not lost when the app is closed.
function keepMovie() {
  const { parts, tops, size, row, wanted: now, own } = movie
  const { path } = parts.find((p) => p.path)
  if (!row) movie.row = setState(Object.assign(newFile(path), { movie: parts, tops, size, wanted: now, format: own }), 'stopped')
  else {
    Object.assign(row, { movie: parts, tops, size, path })
    nameFile(row)
    if (row.state !== 'stopped') setState(row, 'stopped')
    saveList()
  }
  movie.row.touched = true
}

// ---- Changing the row of parts ----

function changeMovie(parts, at, tops = followParts(movie.tops, movie.parts, parts)) {
  stop()
  movie.undo.push({ parts: movie.parts, tops: movie.tops, at: movie.at })
  movie.redo = []
  useMovie(parts, tops, at)
}
function useMovie(parts, tops, at) {
  Object.assign(movie, { parts, tops, size: sizeOfMovie(parts, movie.looks), step: null, now: Math.min(movie.now, parts.length - 1) })
  sayMovie('')
  keepMovie()
  showMovie()
  goTo(at)
}
function back(from, to) {
  if (!movie[from].length) return
  stop()
  const last = movie[from].pop()
  movie[to].push({ parts: movie.parts, tops: movie.tops, at: movie.at })
  useMovie(last.parts, last.tops, last.at)
}

function split() {
  const { parts, at } = movie
  const next = [...partsBetween(parts, 0, at), ...partsBetween(parts, at, Infinity)]
  if (next.length === parts.length) return sayMovie('A part begins or ends here already. Go to the place first.')
  changeMovie(next, at)
}
function dropPart() {
  const { parts, now } = movie
  const begin = beginOf(now)
  changeMovie(parts.filter((_, i) => i !== now), begin)
}
function moveTo(from, to) {
  const { parts, at } = movie
  const into = Math.min(Math.max(at - beginOf(from), 0), lengthOf(parts[from]) - 0.01)
  const next = [...parts]
  next.splice(to, 0, ...next.splice(from, 1))
  changeMovie(next, lasting(next.slice(0, to)) + into)
}
const movePart = (by) => moveTo(movie.now, movie.now + by)

// Choosing the start and the end is done on the cut screen.
function changePart() {
  stop()
  const { parts, now } = movie
  const part = parts[now]
  showCutScreen(lookOf(part), {
    start: part.start, end: part.end, save: 'Done',
    done: ({ start, end }) => changeMovie(parts.map((p, i) => (i === now ? { ...p, start, end } : p)), beginOf(now))
  })
}
// A title screen only has a length. Words that are there until its end stay until its end.
function setBlackLength(lasts) {
  const { parts, now, tops } = movie
  const begin = beginOf(now), end = begin + lengthOf(parts[now])
  const next = parts.map((p, i) => (i === now ? { ...p, end: p.start + lasts } : p))
  const until = tops.map((top) => (!top.whole && top.from > begin - 0.02 && top.from < end && Math.abs(top.to - end) < 0.05 ? { ...top, to: top.to + lasts - end + begin } : top))
  changeMovie(next, begin, followParts(until, parts, next))
}
// Asks for a file if there is none yet, and looks at it.
async function chooseForMovie(path) {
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
  return (movie.looks[path] ??= { ...look, plays: true })
}
async function addToMovie(file) {
  const look = await chooseForMovie(file)
  if (!look) return
  const { path } = look
  const { parts, at } = movie
  showCutScreen(look, {
    start: 0, end: look.duration, save: 'Put it in', at,
    done: ({ start, end }, cover) => {
      const part = { path, start, end }
      changeMovie([...partsBetween(parts, 0, at), part, ...partsBetween(parts, cover ? at + lengthOf(part) : at, Infinity)], at)
    }
  })
}

// ---- Playing the parts as one video ----

// Two players take turns: one plays, and the other already waits at the start of the next part.
const screens = [$('movieA'), $('movieB')]
let front = 0
let playing = false
let settling = false // whether it was just stopped, and nothing else was shown since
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
  if (next && lookOf(next).plays && !goesOn(next)) cue(screens[1 - front], next, seekTo(next, 0))
}
// Whether this part only goes on where the one before it ended.
function goesOn(next) {
  const part = movie.parts[movie.now]
  return runs(part) && runs(next) && !mixes(next) && next.path === part.path && Math.abs(next.start - part.end) < 0.02
}

function goTo(at) {
  settling = false
  const total = lasting(movie.parts)
  movie.at = Math.min(Math.max(at, 0), total)
  let i = 0, begin = 0
  while (i < movie.parts.length - 1 && begin + lengthOf(movie.parts[i]) <= movie.at + 0.001) begin += lengthOf(movie.parts[i++])
  movie.now = i
  const part = movie.parts[i]
  if (lookOf(part).plays) cue(screens[front], part, seekTo(part, Math.min(movie.at - begin, lengthOf(part) - 0.01)))
  const old = fadingOut()
  // What it comes up over goes on below it, as far as its file goes.
  if (old && lookOf(old).plays) cue(screens[1 - front], old, seekTo(old, lengthOf(old) + (runs(old) ? movie.at - begin : 0)))
  if (playing) runPlayers()
  showPicture()
  showPlace()
}

function runPlayers() {
  const part = movie.parts[movie.now]
  playing = true
  ticked = performance.now()
  const old = fadingOut()
  for (const [el, on] of [[screens[1 - front], old && runs(old)], [screens[front], runs(part)]]) {
    if (on) el.play().catch(() => {})
    else el.pause()
  }
  // Until then, the other player is still needed.
  movie.fading = !!old
  if (!old) prepareNext()
}
function play() {
  if (movie.at >= lasting(movie.parts) - 0.05) goTo(0)
  runPlayers()
  showPlace()
  requestAnimationFrame(tick)
}
function stop() {
  settling = playing && !!movie && movie.at < lasting(movie.parts)
  playing = false
  for (const el of screens) el.pause()
  if (movie) showPlace()
}
// Once it stands still, the place becomes the picture that is shown. See SETTLE.
function settle(el) {
  if (!settling || playing || !movie || el !== screens[front]) return
  const part = movie.parts[movie.now]
  if (runs(part) && el.path === part.path && !el.seeking && !el.ended) {
    goTo(beginOf(movie.now) + Math.min(Math.max(el.currentTime - part.start, 0) + SETTLE, lengthOf(part) - 0.01))
  }
}

function tick() {
  if (!playing || !movie) return
  const part = movie.parts[movie.now], el = screens[front], time = performance.now()
  let into
  if (!runs(part)) into = movie.at - beginOf(movie.now) + (time - ticked) / 1000
  else if (el.seeking) into = movie.at - beginOf(movie.now)
  else into = el.ended ? Infinity : el.currentTime - part.start
  ticked = time
  if (into >= lengthOf(part) - 0.005) nextPart()
  else {
    movie.at = beginOf(movie.now) + Math.max(into, 0)
    if (part.reverse && lookOf(part).plays && !el.seeking) el.currentTime = seekTo(part, into)
    if (movie.fading && !fadingOut()) {
      runPlayers()
      showPicture()
    } else if (!lookOf(part).plays) showPicture()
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
  if (!same) {
    front = 1 - front
    if (lookOf(next).plays && screens[front].part !== next) cue(screens[front], next, seekTo(next, 0))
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
  el.addEventListener('pause', () => settle(el))
  el.addEventListener('error', () => { if (el.hasAttribute('src')) cannot() })
  // Only the sound of this video can be played.
  el.addEventListener('loadedmetadata', () => { if (movie && el.path && movie.looks[el.path].video && !el.videoWidth) cannot() })
}
// Without a picture on the screen nothing tells where a part ends, and it would play too far.
document.addEventListener('visibilitychange', () => { if (document.hidden && movie && playing) stop() })

// Shows the player of this part, or a still picture for videos that the page cannot play.
let making = false
let made = '' // which one the still picture is
async function showPicture() {
  const part = movie.parts[movie.now], look = lookOf(part), old = fadingOut()
  screens.forEach((el, i) => {
    const its = i === front ? look : old && lookOf(old)
    el.hidden = !(its && its.plays && its.video)
  })
  $('movieStill').hidden = look.plays || !look.video
  if ($('movieStill').hidden || making) return
  making = true
  let done
  while (movie) {
    const now = movie.parts[movie.now]
    if (lookOf(now).plays || !lookOf(now).video) break
    const at = Math.min(momentOf(now, movie.at - beginOf(movie.now)), lookOf(now).duration - 0.2)
    const key = `${now.path} ${at.toFixed(2)}`
    if (done === key || made === key) break
    done = key
    const r = await window.api.still(now.path, Math.max(at, 0))
    if (!r.error) {
      const old = $('movieStill').src
      made = key
      $('movieStill').src = URL.createObjectURL(new Blob([r.value], { type: 'image/jpeg' }))
      if (old) URL.revokeObjectURL(old)
    }
  }
  making = false
}

// ---- What is on the screen ----

// The first picture of every part, by file and place.
const pictures = new Map()
const pictureKey = (part) => `${part.path} ${momentOf(part, 0).toFixed(2)}`
let drawing = false
async function drawPictures() {
  if (drawing) return
  drawing = true
  let part
  while (movie && (part = movie.parts.find((p) => lookOf(p).video && !pictures.has(pictureKey(p))))) {
    const key = pictureKey(part), { path } = part
    pictures.set(key, null)
    const r = await window.api.still(path, Math.min(momentOf(part, 0), Math.max(0, lookOf(part).duration - 0.2)))
    if (r.error || !movie) continue
    pictures.set(key, URL.createObjectURL(new Blob([r.value], { type: 'image/jpeg' })))
    showPictures()
  }
  drawing = false
}
function showPictures() {
  movie.parts.forEach((part, i) => {
    const url = !part.black && pictures.get(pictureKey(part)), el = $('strip').children[i]
    if (el && url) el.style.setProperty('--picture', `url("${url}")`)
  })
}

// The videos of this movie. Pressing one puts a part of it in.
function showMedia() {
  const add = iconButton('plus', 'Add a video here', () => addToMovie())
  add.id = 'addPartBtn'
  $('media').replaceChildren(...Object.keys(movie.looks).map((path) => {
    const b = Object.assign(document.createElement('button'), { type: 'button', className: 'medium' })
    const name = Object.assign(document.createElement('span'), { className: 'name', textContent: fileName(path), dir: 'auto' })
    b.append(makeFace(path), name)
    setName(b, 'Put a part of it in here')
    b.ariaLabel = `${fileName(path)}: ${b.tip}`
    b.addEventListener('click', () => addToMovie(path))
    return b
  }), add)
}

// Everything that only changes with the parts or the language.
function showMovie() {
  if (!movie) return
  const { parts, looks, wanted: now } = movie
  shownPart = null
  buildParts()
  showMedia()
  const all = Object.keys(looks).filter((path) => [...parts, ...movie.tops].some((p) => p.path === path)).map((path) => looks[path])
  $('movieNote').hidden = all.every((l) => l.plays)
  $('movieNote').textContent = t('Some of these videos cannot be played here, so you see still pictures without sound. They are saved normally.')
  $('movieSaveBtn').tip = t('It will be saved as {format}. You can change this on the main screen.', { format: nameOf(now.format) })
  $('movieSeek').max = lasting(parts)
  if ($('movieMessage').dataset.text) sayMovie($('movieMessage').dataset.text, !$('movieMessage').classList.contains('error'))
  drawPictures()
  showTops()
  showPlace()
}

let seen = null
function showPlace() {
  const { parts, now, at } = movie, part = parts[now]
  showPlaying($('moviePlayBtn'), playing)
  $('movieSeek').value = at
  $('movieSeek').ariaValueText = exactClock(at)
  $('movieNow').textContent = `${exactClock(at)} / ${exactClock(lasting(parts))}`
  $('dropPartBtn').disabled = movie.top === null && !part.black && parts.filter((p) => p.path).length < 2
  showPart()
  showLight()
  if (isCounted(part) && document.activeElement !== $('blackLasts')) $('blackLasts').value = Number(lengthOf(part).toFixed(2))
  $('earlierBtn').disabled = now === 0
  $('laterPartBtn').disabled = now === parts.length - 1
  ;[...$('strip').children].forEach((b, i) => { b.ariaPressed = String(i === now && movie.top === null) })
  // The settings are about this part.
  const key = `${now} ${part.path} ${language}`
  if (seen !== key) {
    seen = key
    $('partFace').replaceChildren(...(part.black ? [] : [makeFace(part.path)]))
    $('partName').textContent = $('partName').title = part.black ? t('Title screen') : fileName(part.path)
  }
  layPlayhead()
  playTops()
}

// ---- The buttons ----

$('movieBtn').addEventListener('click', () => {
  say('')
  openMovie(files.filter((f) => isUsable(f) && f.picked).map((f) => ({ path: fileOf(f) })))
})
$('movieBackBtn').addEventListener('click', closeMovie)
$('moviePlayBtn').addEventListener('click', () => (playing ? stop() : play()))
$('movieSeek').addEventListener('input', () => goTo(Number($('movieSeek').value)))
$('splitBtn').addEventListener('click', split)
$('dropPartBtn').addEventListener('click', () => (movie.top === null ? dropPart() : dropTop()))
$('earlierBtn').addEventListener('click', () => movePart(-1))
$('laterPartBtn').addEventListener('click', () => movePart(1))
$('changePartBtn').addEventListener('click', changePart)
$('blackLasts').addEventListener('change', () => {
  const lasts = Number(plainNumber($('blackLasts').value))
  if (lasts >= 0.1 && lasts <= 3600) return setBlackLength(lasts)
  $('blackLasts').value = Number(lengthOf(movie.parts[movie.now]).toFixed(2))
  sayMovie('Type how many seconds, such as 5.')
})
$('undoBtn').addEventListener('click', () => back('undo', 'redo'))
$('redoBtn').addEventListener('click', () => back('redo', 'undo'))
addEventListener('keydown', (e) => {
  // In a text, the keys undo typing.
  if (!movie || $('movie').hidden || !e.ctrlKey || e.target.matches('textarea, input[type=text]')) return
  if (e.code === 'KeyZ') back(...(e.shiftKey ? ['redo', 'undo'] : ['undo', 'redo']))
  else if (e.code === 'KeyY') back('redo', 'undo')
  else return
  e.preventDefault()
})
$('movieSaveBtn').addEventListener('click', () => {
  const { parts, tops, size, wanted: now, own, row } = movie
  if (isVideo(now.format) && !parts.some((p) => lookOf(p).video)) return sayMovie('None of these files has video. Choose an audio format.')
  const songs = tops.some(isSong)
  if (songs && isGif(now.format)) return sayMovie('A GIF has no sound. Choose another format.')
  if (!songs && !isVideo(now.format) && parts.some((p) => !isFrozen(p) && !lookOf(p).sound)) return sayMovie('One of these files has no sound.')
  closeMovie()
  if (!row) return addJob(parts.find((p) => p.path).path, { movie: parts, tops, size, wanted: now, format: own })
  Object.assign(row, { movie: parts, tops, size, wanted: now })
  setState(row, 'waiting')
  row.row.scrollIntoView({ block: 'nearest' })
  work()
})
