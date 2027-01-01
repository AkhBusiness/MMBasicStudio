// The cut screen: watch a file, mark one or more parts, save each as a file. The movie screen uses it too, to
// choose a part: `use` then says what to do with it, and `at` where in the movie it goes.
// The parts are in order and do not overlap. `now` is the one that is being marked.
let cut = null // { path, duration, video, parts: [{ start, end }], now, use: { start, end, save, at, done } or undefined }
const cutView = makeViewer({ player: $('player'), still: $('still'), seek: $('seek'), play: $('playBtn'), now: $('now') }, () => showCut(), () => meetPart())

// "1:02:03.5", "2:03" or "123" in seconds, or NaN.
function readTime(text) {
  text = plainNumber(text)
  return /^(\d+:){0,2}\d+(\.\d*)?$/.test(text) ? text.split(':').reduce((sum, n) => sum * 60 + Number(n), 0) : NaN
}

function sayCut(text, good = false) {
  $('cutMessage').classList.toggle('error', !good)
  $('cutMessage').textContent = t(($('cutMessage').dataset.text = text))
  $('cutMessage').hidden = !text
}

async function openCut(path) {
  const file = await lookAt(path)
  if (file) showCutScreen(file)
}

function showCutScreen(file, use) {
  cut = { ...file, parts: [{ start: use?.start ?? 0, end: use?.end ?? file.duration }], now: 0, use }
  $('cutTools').hidden = $('equalPanel').hidden = !!use
  $('placeRow').hidden = use?.at === undefined
  document.querySelector('[name="place"][value="push"]').checked = true
  $('home').hidden = $('movie').hidden = true
  $('cut').hidden = false
  cutView.open(file)
  sayCut('')
  if (use?.start) cutView.goTo(use.start)
  showCut()
  $('playBtn').focus()
}

function closeCut() {
  const screen = cut.use ? 'movie' : 'home'
  cut = null
  cutView.close()
  $('cut').hidden = true
  $(screen).hidden = false
}

function showCut() {
  if (!cut) return
  $('screen').hidden = !cut.video
  $('playPartBtn').disabled = !cutView.plays
  $('cutNote').hidden = cutView.plays
  $('cutNote').textContent = t(cut.video
    ? 'This video cannot be played here, so you see still pictures. Move the slider to look through it.'
    : 'This file cannot be played here. Type the start and the end.')
  const { parts, now, duration, use } = cut, { start, end } = parts[now]
  $('from').value = exactClock(start)
  $('to').value = exactClock(end)
  $('length').textContent = t('Length: {time}', { time: exactClock(Math.max(0, end - start)) })
  $('saveBtn').textContent = parts.length > 1 ? t('Save {count} parts', { count: parts.length }) : t(use?.save ?? 'Save the part')
  $('cutDropBtn').disabled = parts.length < 2
  $('cutPictureBtn').disabled = !cut.video || picturing
  $('marked').replaceChildren(...parts.map((p, i) => {
    const el = document.createElement('i')
    el.classList.toggle('chosen', i === now)
    el.style.left = `${(p.start / duration) * 100}%`
    el.style.width = `${(Math.max(0, p.end - p.start) / duration) * 100}%`
    return el
  }))
  $('cutParts').hidden = parts.length < 2
  $('cutParts').replaceChildren(...parts.map((p, i) => {
    const b = Object.assign(document.createElement('button'), { type: 'button', ariaPressed: String(i === now) })
    b.append(Object.assign(document.createElement('b'), { textContent: i + 1 }), `${exactClock(p.start)} – ${exactClock(p.end)}`)
    b.addEventListener('click', () => {
      cut.now = i
      sayCut('')
      cutView.pause()
      cutView.goTo(p.start)
      showCut()
      $('cutParts').children[i].focus()
    })
    return b
  }))
  if ($('cutMessage').dataset.text) sayCut($('cutMessage').dataset.text, !$('cutMessage').classList.contains('error'))
  cutView.show()
}

$('playPartBtn').addEventListener('click', () => {
  const { start, end } = cut.parts[cut.now]
  if (end > start) cutView.play(start, end)
  else sayCut('The end must be after the start.')
})

// ---- Marking ----

// The part at the place that is shown is the one being marked. Between two parts it is one of these.
function meetPart() {
  const { parts, now } = cut, { at } = cutView
  if (at >= parts[now].start - 0.005 && at <= parts[now].end + 0.005) return
  let i = parts.findIndex((p) => at >= p.start && at < p.end)
  if (i < 0) {
    const next = parts.findIndex((p) => p.start > at), last = (next < 0 ? parts.length : next) - 1
    i = now === last || now === next ? now : Math.max(last, 0)
  }
  if (i === now) return
  cut.now = i
  showCut()
  $('cutParts').children[i].scrollIntoView({ block: 'nearest' })
}

// How far it can go without running into another part.
function roomOf(i) {
  const before = cut.parts[i - 1], after = cut.parts[i + 1]
  return [before ? Math.max(before.start, before.end) : 0, after ? Math.min(after.start, after.end) : cut.duration]
}

// `go` shows the new place. That comes first, or the part at the old place would be marked from then on.
function mark(which, at, go = false) {
  const [low, high] = roomOf(cut.now), place = Math.min(Math.max(at, low), high)
  cut.parts[cut.now][which] = place
  if (go) {
    cutView.pause()
    cutView.goTo(place)
  }
  sayCut(Math.abs(place - Math.min(at, cut.duration)) > 0.01 ? 'Parts cannot overlap.' : '')
  showCut()
}
$('fromBtn').addEventListener('click', () => {
  const part = cut.parts[cut.now]
  if (cutView.at >= part.end) part.end = roomOf(cut.now)[1]
  mark('start', cutView.at)
})
$('toBtn').addEventListener('click', () => {
  const part = cut.parts[cut.now]
  if (cutView.at <= part.start) part.start = roomOf(cut.now)[0]
  mark('end', cutView.at)
})
for (const [id, which] of [['from', 'start'], ['to', 'end']]) {
  $(id).addEventListener('change', () => {
    const at = readTime($(id).value), part = cut.parts[cut.now]
    if (Number.isNaN(at)) {
      $(id).value = exactClock(part[which])
      return sayCut('Type a time such as 1:25.')
    }
    mark(which, at, true)
  })
}

// ---- Several parts ----

function setParts(parts, now) {
  Object.assign(cut, { parts, now })
  sayCut('')
  showCut()
}
$('cutSplitBtn').addEventListener('click', () => {
  const { at } = cutView, { parts } = cut, i = parts.findIndex((p) => at > p.start + 0.05 && at < p.end - 0.05)
  if (i < 0) return sayCut('A part begins or ends here already. Go to the place first.')
  const { start, end } = parts[i]
  setParts(parts.toSpliced(i, 1, { start, end: at }, { start: at, end }), i + 1)
})
// Where no part is yet, up to the next one.
$('cutAddBtn').addEventListener('click', () => {
  const { at } = cutView, { parts, duration } = cut, next = parts.findIndex((p) => p.start > at), i = next < 0 ? parts.length : next
  const end = parts[i]?.start ?? duration
  if (at < (parts[i - 1]?.end ?? 0) || end - at < 0.05) return sayCut('There is a part here already. Split it, or make it shorter first.')
  setParts(parts.toSpliced(i, 0, { start: at, end }), i)
})
$('cutDropBtn').addEventListener('click', () => {
  const { parts, now } = cut
  setParts(parts.toSpliced(now, 1), Math.min(now, parts.length - 2))
  cutView.pause()
  cutView.goTo(cut.parts[cut.now].start)
})

// From the start of the first part to the end of the last one. So it can be done again with another number.
const MOST_PARTS = 100
const SHORTEST_PART = 0.1
function splitEqually() {
  const from = cut.parts[0].start, all = cut.parts.at(-1).end - from, text = $('equalValue').value
  let count, each
  if (all <= 0) return sayCut('The end must be after the start.')
  if ($('equalKind').value === 'count') {
    count = Number(plainNumber(text))
    if (!Number.isInteger(count) || count < 2 || count > MOST_PARTS) return sayCut('Type a number from 2 to 100.')
    each = all / count
  } else {
    each = readTime(text)
    if (!(each > 0)) return sayCut('Type a time such as 1:25.')
    // What is left at the end is a shorter part, unless it is hardly anything.
    count = Math.ceil((all - 0.3) / each)
    if (count < 2) return sayCut('This time is too long for this file.')
    if (count > MOST_PARTS) return sayCut('This makes more than 100 parts. Type a longer time.')
  }
  if (each < SHORTEST_PART) return sayCut('These parts would be too short.')
  const places = Array.from({ length: count + 1 }, (_, i) => (i === count ? from + all : from + i * each))
  setParts(places.slice(1).map((end, i) => ({ start: places[i], end })), 0)
  cutView.pause()
  cutView.goTo(from)
}
$('equalBtn').addEventListener('click', splitEqually)
$('equalValue').addEventListener('keydown', (e) => { if (e.key === 'Enter') splitEqually() })
$('equalKind').addEventListener('change', () => { $('equalValue').value = $('equalKind').value === 'count' ? '2' : '1:00' })

// ---- A picture ----

let picturing = false
$('cutPictureBtn').addEventListener('click', async () => {
  cutView.pause()
  const { path } = cut
  $('cutPictureBtn').disabled = picturing = true
  const r = await window.api.savePicture(path, cutView.at)
  picturing = false
  if (!cut) return
  $('cutPictureBtn').disabled = !cut.video
  if (cut.path === path) sayCut(r.error ?? t('Saved: {name}', { name: r.value }), !r.error)
})

$('backBtn').addEventListener('click', closeCut)
$('saveBtn').addEventListener('click', () => {
  const { path, parts, use } = cut, wrong = parts.findIndex((p) => p.end <= p.start)
  if (wrong >= 0) {
    cut.now = wrong
    showCut()
    return sayCut('The end must be after the start.')
  }
  closeCut()
  if (use) use.done(parts[0], document.querySelector('[name="place"]:checked').value === 'cover')
  else if (parts.length === 1) addPart(path, parts[0])
  else parts.forEach((part, i) => addPart(path, { ...part, number: i + 1, of: parts.length }))
})
