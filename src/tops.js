// What lies on top of a movie: texts, logos and small videos. Added sounds are kept with them, see songs.js. The movie keeps them in `movie.tops`:
// { id, kind, from, to, whole, size, place or x and y } with { text, color }, { path, shape } or
// { path, shape, start, sound }. Times are in the movie, and x and y are the middle, as parts of its size.
const TOPS = {
  text: { min: 3, max: 40, size: 8, place: 's' },
  picture: { min: 5, max: 100, size: 18, place: 'ne' },
  video: { min: 10, max: 100, size: 30, place: 'se' },
  sound: {}
}

// The movie gets the picture size that is shown for the longest time. The app itself decides the same way.
function sizeOfMovie(parts, looks) {
  const seen = new Map()
  for (const part of parts) {
    const look = looks[part.path]
    if (!look?.video) continue
    const key = `${look.width}x${look.height}`
    seen.set(key, { size: [look.width, look.height], time: (seen.get(key)?.time ?? 0) + lengthOf(part) })
  }
  const best = [...seen.values()].sort((a, b) => b.time - a.time || b.size[0] * b.size[1] - a.size[0] * a.size[1])[0]
  return best ? best.size.map((n) => Math.max(1, Math.round(n / 2)) * 2) : null
}

// From when to when it is seen.
const timeOfTop = (top, total) => (top.whole ? [0, total] : [top.from, Math.min(top.to, total)])

// ---- Drawing texts: the same way on the screen and in the saved movie ----

const pen = document.createElement('canvas').getContext('2d')
const fontOf = (px) => `600 ${px}px "Segoe UI", sans-serif`
const isRtl = (line) => /^[^\p{L}]*[\p{Script=Arabic}\p{Script=Hebrew}]/u.test(line)

// Breaks a text into lines. Everything is counted in units: the movie's shorter side has 1000.
function layText(top, [w, h]) {
  const unit = 1000 / Math.min(w, h), wide = w * unit * 0.94, high = h * unit * 0.94
  for (let px = top.size * 10; ; px *= 0.9) {
    pen.font = fontOf(px)
    const edge = px * 0.2, long = (line) => pen.measureText(line).width + 2 * edge
    const lines = top.text.split('\n').flatMap((line) => {
      const out = ['']
      for (const word of line.trim().split(/\s+/)) {
        const more = out.at(-1) ? `${out.at(-1)} ${word}` : word
        if (out.at(-1) && long(more) > wide) out.push(word)
        else out[out.length - 1] = more
      }
      return out
    })
    const width = Math.max(...lines.map(long)), height = lines.length * px * 1.35 + edge
    // What is still too large gets smaller letters.
    if ((width <= wide && height <= high) || px < 5) return { lines, px, edge, width, height, unit }
  }
}
function paintText(canvas, top, laid, scale) {
  canvas.width = Math.ceil(laid.width * scale)
  canvas.height = Math.ceil(laid.height * scale)
  const c = canvas.getContext('2d')
  c.scale(canvas.width / laid.width, canvas.height / laid.height)
  c.font = fontOf(laid.px)
  c.textAlign = 'center'
  c.textBaseline = 'middle'
  c.lineJoin = 'round'
  c.lineWidth = laid.px * 0.14
  // An edge in the other tone, so that it can be read on any picture.
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(top.color.slice(i, i + 2), 16))
  c.strokeStyle = r * 0.3 + g * 0.59 + b * 0.11 > 90 ? 'rgb(0 0 0 / .8)' : 'rgb(255 255 255 / .8)'
  c.fillStyle = top.color
  laid.lines.forEach((line, i) => {
    c.direction = isRtl(line) ? 'rtl' : 'ltr'
    const y = laid.edge / 2 + (i + 0.5) * laid.px * 1.35
    c.strokeText(line, laid.width / 2, y)
    c.fillText(line, laid.width / 2, y)
  })
}

// Where it is, as parts of the movie's width and height.
function boxOfTop(top, size, laid) {
  const [w, h] = size
  let width, height
  if (top.kind === 'text') [width, height] = [laid.width / laid.unit / w, laid.height / laid.unit / h]
  else {
    // As large as it can be inside this much of the movie.
    const tall = Math.min((top.size / 100) * w / top.shape, (top.size / 100) * h)
    ;[width, height] = [(tall * top.shape) / w, tall / h]
  }
  const gap = Math.min(w, h) * 0.03, { place } = top
  const put = (part, gap, before, after, middle) => {
    const room = 1 - part
    if (!place) return Math.min(Math.max(middle - part / 2, 0), room)
    if (place.includes(before)) return Math.min(gap, room)
    return place.includes(after) ? Math.max(room - gap, 0) : room / 2
  }
  return { left: put(width, gap / w, 'w', 'e', top.x), top: put(height, gap / h, 'n', 's', top.y), width, height }
}

// What the app needs to save them. `file` is the movie on the list.
async function readyTops(file) {
  const total = lasting(file.movie), out = []
  if (!file.size) return out
  for (const top of (file.tops ?? []).filter((x) => !isSong(x))) {
    const [from, to] = timeOfTop(top, total)
    if (!(to - from > 0.01) || (top.kind === 'text' && !top.text.trim())) continue
    const laid = top.kind === 'text' ? layText(top, file.size) : null
    const ready = { ...boxOfTop(top, file.size, laid), from, to, path: top.path, start: top.kind === 'video' ? top.start : null, sound: !!top.sound }
    if (laid) {
      const canvas = document.createElement('canvas')
      paintText(canvas, top, laid, 1 / laid.unit)
      const blob = await new Promise((done) => canvas.toBlob(done))
      ready.png = [...new Uint8Array(await blob.arrayBuffer())]
    }
    out.push(ready)
  }
  return out
}

// ---- Staying with the parts below ----

const sourceOf = (part) => (isFrozen(part) ? `still ${part.id}` : part.path ?? part.black)
// Which moment of its own that is, and how long after its start a moment comes.
const markOf = (part, into) => (part.reverse ? part.end - into : part.start + into)
const intoOf = (part, moment) => (part.reverse ? part.end - moment : moment - part.start)

// When the row of parts changes, what lies on a part goes where that moment of the part goes.
function followParts(tops, old, parts) {
  const total = lasting(parts)
  return tops.flatMap((top) => {
    // A sound goes on playing where it is.
    if (top.whole || (isSong(top) && top.from < total - 0.1)) return top
    let part, begin = 0, moment, best = null
    for (const p of old) {
      if (top.from < begin + lengthOf(p) - 0.001) {
        part = p
        moment = markOf(p, top.from - begin)
        break
      }
      begin += lengthOf(p)
    }
    begin = 0
    for (const p of part ? parts : []) {
      const into = intoOf(p, moment), at = begin + into
      if (sourceOf(p) === sourceOf(part) && into > -0.02 && into < lengthOf(p) - 0.001 && (best === null || Math.abs(at - top.from) < Math.abs(best - top.from))) best = Math.max(at, begin)
      begin += lengthOf(p)
    }
    // The words of a title screen go away with it.
    if (best === null && part?.black) return []
    const lasts = top.to - top.from
    let from = best ?? top.from
    if (from > total - 0.1) from = Math.max(0, total - lasts)
    return { ...top, from, to: from + lasts }
  })
}

// ---- Adding and changing ----

const newId = () => Math.max(0, ...movie.tops.map((top) => top.id), ...movie.parts.map((p) => p.black ?? p.id ?? 0)) + 1
const chosenTop = () => movie?.tops.find((top) => top.id === movie.top)

// Puts one more on top, from the place that is shown.
function addTop(kind, lasts, more) {
  const { at, tops } = movie, total = lasting(movie.parts)
  const from = at > total - 0.1 ? Math.max(0, total - lasts) : at
  const { size, place } = TOPS[kind]
  const top = { id: newId(), kind, from, to: from + lasts, whole: false, size, place, ...more }
  changeMovie(movie.parts, from, [...tops, top])
  // Its settings are needed now.
  setPanel('settings', true)
  openTop(top)
}
const addText = () => {
  stop()
  addTop('text', 5, { text: t('Your text'), color: '#ffffff' })
  $('topText').focus()
  $('topText').select()
}
// A black part with words on it.
function addTitle() {
  const { parts, at, tops } = movie
  const before = partsBetween(parts, 0, at), id = newId(), begin = lasting(before)
  const next = [...before, { black: id, start: 0, end: 5 }, ...partsBetween(parts, at, Infinity)]
  const top = { id, kind: 'text', from: begin, to: begin + 5, whole: false, size: 12, place: 'c', text: t('Your text'), color: '#ffffff' }
  changeMovie(next, begin, [...followParts(tops, parts, next), top])
  setPanel('settings', true)
  openTop(top)
  $('topText').focus()
  $('topText').select()
}
async function addPicture(path) {
  if (!movie) return
  stop()
  path ??= (await window.api.choosePicture()).value
  if (!path || !movie) return
  const r = await window.api.picture(path)
  // Photos that the camera marked as turned have their real shape only here.
  const img = new Image()
  img.src = window.api.playable(path)
  const seen = !r.error && (await img.decode().then(() => true, () => false))
  if (!movie) return
  if (!seen) return sayMovie(r.error ?? 'This picture cannot be used.')
  addTop('picture', 5, { path, shape: img.naturalWidth / img.naturalHeight, whole: true })
}
async function addSmall() {
  const look = await chooseForMovie()
  if (!look) return
  if (!look.video) return sayMovie('This file has no video.')
  const { path } = look
  showCutScreen(look, {
    start: 0, end: look.duration, save: 'Put it in',
    done: ({ start, end }) => addTop('video', end - start, { path, shape: look.width / look.height, start, sound: true })
  })
}

// Changes the chosen one. A drag or a typed text has one name in `step`, and is undone at once.
function editTop(values, step) {
  const { parts, tops, at } = movie
  if (!step || movie.step !== step) {
    movie.undo.push({ parts, tops, at })
    movie.redo = []
  }
  movie.step = step
  movie.tops = tops.map((top) => (top.id === movie.top ? { ...top, ...values } : top))
  sayMovie('')
  keepMovie()
  showTops()
}
const stepDone = () => { if (movie) movie.step = null }

const dropTop = () => changeMovie(movie.parts, movie.at, movie.tops.filter((top) => top.id !== movie.top))

function openTop(top) {
  movie.top = top.id
  stepDone()
  const [from, to] = timeOfTop(top, lasting(movie.parts))
  if (movie.at < from || movie.at >= to) goTo(from)
  showTops()
  showPlace()
}
function closeTop() {
  movie.top = null
  stepDone()
  sayMovie('')
  showTops()
  showPlace()
  $('settingsPanel').scrollIntoView({ block: 'start' })
}

// ---- On the picture ----

const topViews = new Map() // by id: { el, inner, key, drawn }

function viewOfTop(top) {
  const look = movie.looks[top.path], still = top.kind === 'video' && !look.plays
  const key = `${top.kind} ${top.path} ${still && top.start}`
  let view = topViews.get(top.id)
  if (view?.key === key) return view
  view?.el.remove()
  const el = Object.assign(document.createElement('div'), { className: 'onTop', hidden: true })
  setName(el, 'Drag it on the picture to move it.')
  const inner = document.createElement(top.kind === 'text' ? 'canvas' : top.kind === 'video' && !still ? 'video' : 'img')
  if (still) {
    window.api.still(top.path, Math.min(top.start, Math.max(0, look.duration - 0.2))).then((r) => {
      if (r.error) return
      inner.onload = () => URL.revokeObjectURL(inner.src)
      inner.src = URL.createObjectURL(new Blob([r.value], { type: 'image/jpeg' }))
    })
  } else if (top.kind !== 'text') inner.src = window.api.playable(top.path)
  if (inner.tagName === 'VIDEO') {
    inner.preload = 'auto'
    const cannot = () => {
      if (!movie || !movie.looks[top.path].plays || topViews.get(top.id)?.inner !== inner) return
      movie.looks[top.path].plays = false
      showMovie()
    }
    inner.addEventListener('error', cannot)
    inner.addEventListener('loadedmetadata', () => { if (!inner.videoWidth) cannot() })
  }
  inner.draggable = false
  el.append(inner)
  el.addEventListener('pointerdown', (e) => dragTop(e, top.id, el))
  view = { el, inner, key }
  topViews.set(top.id, view)
  return view
}

function dragTop(e, id, el) {
  if (e.button || !movie) return
  e.preventDefault()
  stop()
  const top = movie.tops.find((x) => x.id === id)
  if (movie.top !== id) openTop(top)
  const frame = $('movieFrame').getBoundingClientRect(), box = topViews.get(id).box
  const x = box.left + box.width / 2, y = box.top + box.height / 2
  let moved = false
  el.setPointerCapture(e.pointerId)
  el.onpointermove = (m) => {
    const dx = m.clientX - e.clientX, dy = m.clientY - e.clientY
    if (!movie || (!moved && Math.hypot(dx, dy) < 4)) return
    moved = true
    editTop({ place: null, x: x + dx / frame.width, y: y + dy / frame.height }, `${id} drag`)
  }
  el.onpointerup = el.onpointercancel = () => {
    el.onpointermove = el.onpointerup = el.onpointercancel = null
    stepDone()
  }
}

// Shows everything that changes with the tops, the parts or the language.
function showTops() {
  if (!movie) return
  const { size } = movie, tops = movie.tops.filter((top) => !isSong(top))
  if (!chosenTop()) movie.top = null
  $('movieFrame').style.setProperty('--ratio', size ? size[0] / size[1] : 16 / 9)
  for (const [id, view] of topViews) {
    if (size && tops.some((top) => top.id === id)) continue
    view.el.remove()
    topViews.delete(id)
  }
  for (const top of size ? tops : []) {
    const view = viewOfTop(top)
    const laid = top.kind === 'text' ? layText(top, size) : null
    const drawn = laid && JSON.stringify([top.text, top.color, top.size, size])
    if (laid && view.drawn !== drawn) {
      paintText(view.inner, top, laid, 1)
      view.drawn = drawn
    }
    view.box = boxOfTop(top, size, laid)
    for (const [side, part] of Object.entries(view.box)) view.el.style[side] = `${part * 100}%`
    view.el.classList.toggle('chosen', top.id === movie.top)
    // The later ones lie on the earlier ones.
    view.el.style.zIndex = tops.indexOf(top) + 1
    if (!view.el.isConnected) $('movieFrame').append(view.el)
  }
  readyPlayers()
  buildLanes()
  showTopPanel()
  $('undoBtn').disabled = !movie.undo.length
  $('redoBtn').disabled = !movie.redo.length
  playTops()
}

// Shows, plays and hides them at the right time.
function playTops() {
  const { at, tops } = movie, total = lasting(movie.parts)
  playSongs()
  for (const top of tops) {
    const view = topViews.get(top.id)
    if (!view) continue
    const [from, to] = timeOfTop(top, total)
    const seen = at >= from - 0.001 && (at < to - 0.001 || (to >= total - 0.001 && at >= total - 0.001))
    view.el.hidden = !seen
    if (view.inner.tagName !== 'VIDEO') continue
    const el = view.inner, place = seen ? top.start + at - from : top.start, off = Math.abs(el.currentTime - place)
    el.muted = !top.sound
    if (seen && playing) {
      if (off > 0.25 && !el.seeking) el.currentTime = place
      if (el.paused && !el.ended) el.play().catch(() => {})
    } else {
      if (!el.paused) el.pause()
      if (off > 0.03) el.currentTime = place
    }
  }
}

// ---- The buttons ----

const nameOfTop = (top) => (top.kind === 'text' ? top.text.trim().split('\n')[0] || t('Text') : fileName(top.path))

// What is chosen has its settings at the left. Otherwise they are about the part that is shown.
function showTopPanel() {
  const top = chosenTop(), { size } = movie
  $('partPanel').hidden = !!top
  $('topPanel').hidden = !top
  for (const id of ['addTextBtn', 'addPictureBtn', 'addSmallBtn', 'addTitleBtn', 'moviePictureBtn']) $(id).disabled = !size
  if (!top) return
  const { min, max } = TOPS[top.kind], [from, to] = timeOfTop(top, lasting(movie.parts))
  setIcon($('topIcon'), TOP_ICONS[top.kind])
  $('topName').textContent = $('topName').title = top.kind === 'text' ? t('Text') : nameOfTop(top)
  $('topWhere').hidden = isSong(top)
  $('songPanel').hidden = !isSong(top)
  if (isSong(top)) showSong(top)
  $('topText').hidden = $('topColors').hidden = top.kind !== 'text'
  $('topSoundLabel').hidden = top.kind !== 'video' || !movie.looks[top.path].sound
  $('topWholeLabel').hidden = $('topUntil').hidden = top.kind === 'video'
  $('topPartBtn').hidden = !isTimed(top)
  if (top.kind === 'text') {
    if ($('topText').value !== top.text) $('topText').value = top.text
    $('topColor').value = top.color
    for (const b of $('topColors').querySelectorAll('[data-color]')) b.ariaPressed = String(b.dataset.color === top.color)
  }
  for (const b of $('topPlace').children) b.ariaPressed = String(b.dataset.place === top.place)
  Object.assign($('topSize'), { min, max })
  $('topSize').value = top.size
  $('topSound').checked = !!top.sound
  $('topWhole').checked = top.whole
  if (document.activeElement !== $('topFrom')) $('topFrom').value = exactClock(from)
  if (document.activeElement !== $('topTo')) $('topTo').value = exactClock(to)
  for (const id of ['topFrom', 'topFromBtn', 'topTo', 'topToBtn']) $(id).disabled = top.whole
}

$('addTextBtn').addEventListener('click', addText)
$('addTitleBtn').addEventListener('click', addTitle)
$('addPictureBtn').addEventListener('click', () => addPicture())
$('addSmallBtn').addEventListener('click', addSmall)
$('topDoneBtn').addEventListener('click', closeTop)
for (const b of $('topColors').querySelectorAll('[data-color]')) {
  b.style.setProperty('--color', b.dataset.color)
  b.addEventListener('click', () => editTop({ color: b.dataset.color }))
}
for (const b of $('topPlace').children) b.addEventListener('click', () => editTop({ place: b.dataset.place }))

$('topText').addEventListener('input', () => editTop({ text: $('topText').value }, `${movie.top} text`))
$('topColor').addEventListener('input', () => editTop({ color: $('topColor').value }, `${movie.top} color`))
$('topSize').addEventListener('input', () => editTop({ size: Number($('topSize').value) }, `${movie.top} size`))
for (const id of ['topText', 'topColor', 'topSize']) $(id).addEventListener('change', stepDone)
$('topSound').addEventListener('change', () => editTop({ sound: $('topSound').checked }))
$('topWhole').addEventListener('change', () => {
  const top = chosenTop()
  editTop({ whole: $('topWhole').checked })
  if (!$('topWhole').checked && (movie.at < top.from || movie.at >= top.to)) goTo(top.from)
})

// Moving the start of a video or a sound moves all of it. A text or a picture keeps its end where it can.
function timeTop(which, at) {
  const top = chosenTop(), total = lasting(movie.parts), [from, to] = timeOfTop(top, total)
  if (which === 'from') {
    if (at > total - 0.1) return sayMovie('The movie ends before this.')
    editTop({ from: at, to: isTimed(top) || at >= to - 0.05 ? at + top.to - top.from : to })
  } else {
    if (at < from + 0.05) return sayMovie('The end must be after the start.')
    editTop({ to: Math.min(at, total, isSong(top) ? from + lookOfTop(top).duration - top.start : total) })
  }
}
$('topFromBtn').addEventListener('click', () => timeTop('from', movie.at))
$('topToBtn').addEventListener('click', () => timeTop('to', movie.at))
for (const [id, which] of [['topFrom', 'from'], ['topTo', 'to']]) {
  $(id).addEventListener('change', () => {
    const at = readTime($(id).value)
    if (Number.isNaN(at)) sayMovie('Type a time such as 1:25.')
    else {
      stop()
      timeTop(which, at)
      const [from, to] = timeOfTop(chosenTop(), lasting(movie.parts))
      if (movie.at < from || movie.at >= to) goTo(from)
    }
    const [from, to] = timeOfTop(chosenTop(), lasting(movie.parts))
    $('topFrom').value = exactClock(from)
    $('topTo').value = exactClock(to)
  })
}
$('topPartBtn').addEventListener('click', () => {
  stop()
  const top = chosenTop()
  showCutScreen(lookOfTop(top), {
    start: top.start, end: top.start + top.to - top.from, save: 'Done',
    done: ({ start, end }) => {
      editTop({ start, to: top.from + end - start })
      goTo(top.from)
    }
  })
})
