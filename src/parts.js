// How a part of a movie looks: its colors, how it begins, backwards, standing still, less shaking and noise.
// A part may have { bright, contrast, color } from -100 to 100, { reverse, steady, clean }, fade: { black, lasts },
// and { still, id }: then it only shows the picture at that moment of its file.
const isFrozen = (part) => part.still != null
// These last as long as they are told to.
const isCounted = (part) => !!part.black || isFrozen(part)
// Whether its player runs by itself.
const runs = (part) => lookOf(part).plays && !part.reverse && !isFrozen(part)
// Which moment of its file is seen, some seconds after the part began.
const momentOf = (part, into) => (isFrozen(part) ? part.still : part.reverse ? part.end - into : part.start + into)
// For a player, which shows nothing at the very end of its file.
const seekTo = (part, into) => Math.max(0, Math.min(momentOf(part, into), lookOf(part).duration - 0.03))

// How long part `i` takes to come up: at most half of itself and of the one before. The app itself counts the same way.
function fadeOf(i) {
  const { parts } = movie, { fade } = parts[i]
  return fade ? Math.min(fade.lasts, lengthOf(parts[i]) / 2, i ? lengthOf(parts[i - 1]) / 2 : Infinity) : 0
}
const mixes = (part) => !!part.fade && !part.fade.black
// The part before, while the one that is shown comes up over it.
function fadingOut() {
  const { parts, now, at } = movie
  return now && mixes(parts[now]) && at - beginOf(now) < fadeOf(now) ? parts[now - 1] : null
}

// A video that the page cannot play only has still pictures, and nothing can come up over those.
const isUnseen = (part) => lookOf(part).video && !lookOf(part).plays

// The same numbers as in the app itself.
const filterOf = ({ bright = 0, contrast = 0, color = 0 }) => (bright || contrast || color
  ? `brightness(${1 + bright / 150}) contrast(${1 + contrast / 150}) saturate(${1 + color / 100})` : '')

// How much of this part is seen at this moment: `light` is less near black, and `up` while it comes up over `old`.
function lightNow() {
  const { parts, now, at } = movie, part = parts[now], into = at - beginOf(now), old = fadingOut()
  const lasts = fadeOf(now), next = parts[now + 1], share = (a, b) => Math.min(Math.max(a / b, 0), 1)
  let light = 1
  if (part.fade && !now) light = share(into, lasts)
  else if (part.fade?.black) light = share(into, lasts / 2)
  if (next?.fade?.black) light = Math.min(light, share(lengthOf(part) - into, fadeOf(now + 1) / 2))
  return { part, into, old, light, up: old ? share(into, lasts) : 1 }
}

// Colors, fades and how loud it is at the moment that is shown.
function showLight() {
  const now = lightNow(), { part, old, light } = now, up = old && isUnseen(old) ? 1 : now.up
  const el = screens[front], other = screens[1 - front]
  for (const view of [el, $('movieStill')]) {
    view.style.filter = filterOf(part)
    view.style.opacity = light * up
    view.style.zIndex = 0
    // Around a picture of another shape it is black, also while it comes up.
    view.style.background = old ? '#000' : ''
  }
  el.volume = light * up
  other.style.zIndex = -1
  other.style.filter = old ? filterOf(old) : ''
  other.style.opacity = old && part.black ? 1 - up : 1
  other.volume = old ? 1 - up : 1
}

// Saves what is seen at this moment, with everything on top.
async function saveMoviePicture() {
  stop()
  const { parts, tops, size } = movie, { part, into, old, light, up } = lightNow()
  // At the very end, what was seen last is still shown.
  const at = Math.min(movie.at, lasting(parts) - 0.01)
  // The same moment as on the screen. A part that is only sound is black.
  const layer = (p, seconds, seen) => (lookOf(p).video ? { ...p, moment: seekTo(p, seconds), light: seen } : { start: 0, end: 1, moment: 0, light: seen })
  const layers = [layer(part, Math.min(into, lengthOf(part) - 0.01), light * up)]
  if (old) layers.unshift(layer(old, lengthOf(old) + (runs(old) ? into : 0), 1))
  const name = (part.path ? part : parts.find((p) => p.path)).path
  $('moviePictureBtn').disabled = true
  const seen = (await readyTops({ movie: parts, tops, size })).filter((top) => at >= top.from - 0.001 && at < top.to)
    .map((top) => (top.start === null ? top : { ...top, start: top.start + at - top.from }))
  const r = await window.api.saveMoviePicture(layers, seen, size, name)
  $('moviePictureBtn').disabled = false
  if (movie) sayMovie(r.error ?? t('Saved: {name}', { name: r.value }), !r.error)
}
$('moviePictureBtn').addEventListener('click', saveMoviePicture)

// ---- Changing it ----

// A slider that is dragged has one name in `step`, and is undone at once.
function editPart(values, step) {
  const { parts, tops, at, now } = movie
  if (!step || movie.step !== step) {
    movie.undo.push({ parts, tops, at })
    movie.redo = []
  }
  movie.step = step
  movie.parts = parts.map((p, i) => (i === now ? { ...p, ...values } : p))
  sayMovie('')
  keepMovie()
  $('undoBtn').disabled = false
  $('redoBtn').disabled = true
  showPlace()
}
// What can be seen on the timeline too.
function remakePart(values) {
  const { parts, now, at, tops } = movie
  changeMovie(parts.map((p, i) => (i === now ? { ...p, ...values } : p)), at, tops)
}

// Lets the picture that is shown stand still for 3 seconds, and goes on after it.
function freeze() {
  const { parts, now, at } = movie, part = parts[now], { path, bright, contrast, color, clean } = part
  const still = { path, still: momentOf(part, Math.min(at - beginOf(now), lengthOf(part))), id: newId(), start: 0, end: 3, bright, contrast, color, clean }
  changeMovie([...partsBetween(parts, 0, at), still, ...partsBetween(parts, at, Infinity)], at)
}

let shownPart = null
const SLIDERS = { partBright: 'bright', partContrast: 'contrast', partColor: 'color' }
const SWITCHES = { reverseBtn: 'reverse', steadyBtn: 'steady', cleanBtn: 'clean' }
function showPart() {
  const { parts, now } = movie, part = parts[now]
  if (shownPart === part) return
  shownPart = part
  const old = now && mixes(part) ? parts[now - 1] : null
  const seen = !part.black && lookOf(part).video, frozen = isFrozen(part)
  $('changePartBtn').hidden = isCounted(part)
  $('blackLabel').hidden = !isCounted(part)
  $('partTimes').textContent = isCounted(part) ? '' : timesOf(part)
  $('freezeBtn').hidden = !seen || frozen
  $('partColors').hidden = !seen
  $('plainBtn').hidden = !seen
  $('plainBtn').disabled = !filterOf(part)
  for (const [id, name] of Object.entries(SLIDERS)) {
    $(id).value = part[name] ?? 0
    $(`${id}Value`).textContent = part[name] ?? 0
  }
  for (const [id, name] of Object.entries(SWITCHES)) $(id).ariaPressed = String(!!part[name])
  $('reverseBtn').hidden = isCounted(part)
  $('steadyBtn').hidden = !seen || frozen
  $('cleanBtn').hidden = !seen
  $('partFade').value = !part.fade ? '' : part.fade.black || !now ? 'black' : 'mix'
  // There is nothing before the first one.
  $('partFade').querySelector('[value="mix"]').disabled = !now
  $('fadeLabel').hidden = !part.fade
  $('fadeLasts').value = part.fade?.lasts ?? 1
  $('fadeTime').textContent = t('{seconds} s', { seconds: part.fade?.lasts ?? 1 })
  $('partNote').textContent = [
    part.reverse && t('Here it plays without sound and not smoothly. The saved movie is smooth and has its sound.'),
    (part.steady || part.clean) && t('You see less shaking and noise in the saved movie.'),
    old && isUnseen(old) && t('You see this fade in the saved movie.')
  ].filter(Boolean).join(' ')
  $('partNote').hidden = !$('partNote').textContent
}

for (const [id, name] of Object.entries(SLIDERS)) {
  $(id).addEventListener('input', () => editPart({ [name]: Number($(id).value) }, `part ${name}`))
  $(id).addEventListener('change', stepDone)
}
$('plainBtn').addEventListener('click', () => editPart({ bright: 0, contrast: 0, color: 0 }))
$('reverseBtn').addEventListener('click', () => remakePart({ reverse: !movie.parts[movie.now].reverse }))
for (const id of ['steadyBtn', 'cleanBtn']) $(id).addEventListener('click', () => editPart({ [SWITCHES[id]]: !movie.parts[movie.now][SWITCHES[id]] }))
$('freezeBtn').addEventListener('click', freeze)
$('partFade').addEventListener('change', () => {
  const kind = $('partFade').value, { parts, now } = movie
  const fade = kind ? { black: kind === 'black', lasts: parts[now].fade?.lasts ?? 1 } : undefined
  remakePart({ fade })
})
$('fadeLasts').addEventListener('input', () => {
  const part = movie.parts[movie.now]
  stop()
  editPart({ fade: { ...part.fade, lasts: Number($('fadeLasts').value) } }, 'part fade')
})
$('fadeLasts').addEventListener('change', stepDone)
