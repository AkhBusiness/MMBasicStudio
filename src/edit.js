// The edit screen: rotate, flip and crop the picture, and change the speed.
// Like the app itself, it turns first, then mirrors, then crops what is seen.
let edit = null // { path, duration, video, width, height, turns, mirror, flip, crop: { x, y, w, h }, speed, wanted }
const editView = makeViewer({ player: $('editPlayer'), still: $('editStill'), seek: $('editSeek'), play: $('editPlayBtn'), now: $('editNow') }, () => showEdit())
const WHOLE = { x: 0, y: 0, w: 1, h: 1 }
const UNCHANGED = { turns: 0, mirror: false, flip: false, crop: WHOLE, speed: 1 }

function sayEdit(text) {
  $('editMessage').textContent = t(($('editMessage').dataset.text = text))
  $('editMessage').hidden = !text
}

async function openEdit(path, own) {
  const now = wanted(own)
  if (!now) return
  const file = await lookAt(path)
  if (!file) return
  const problem = isVideo(now.format) && !file.video ? 'This file has no video. Choose an audio format.' : !isVideo(now.format) && !file.sound ? 'This file has no sound.' : ''
  if (problem) {
    say(problem)
    return $('message').scrollIntoView({ block: 'nearest' })
  }
  // When only the sound is saved, there is no picture to change.
  edit = { ...file, video: file.video && isVideo(now.format), ...UNCHANGED, wanted: now }
  $('editName').textContent = $('editName').title = path.split(/[\\/]/).pop()
  $('speed').value = '1'
  $('home').hidden = true
  $('edit').hidden = false
  editView.open(edit)
  $('editPlayer').playbackRate = 1
  sayEdit('')
  showEdit()
  $('editPlayBtn').focus()
}

function closeEdit() {
  edit = null
  editView.close()
  $('edit').hidden = true
  $('home').hidden = false
}

// The size of the picture after turning, before cropping.
const turnedSize = () => (edit.turns % 2 ? [edit.height, edit.width] : [edit.width, edit.height])
const isCropped = () => edit.crop.w < 0.999 || edit.crop.h < 0.999
const isUnchanged = () => !edit.turns && !edit.mirror && !edit.flip && !isCropped() && edit.speed === 1

function showEdit() {
  if (!edit) return
  $('editScreen').hidden = $('tools').hidden = !edit.video
  $('editNote').hidden = editView.plays
  $('editNote').textContent = t(edit.video
    ? 'This video cannot be played here, so you see still pictures. Move the slider to look through it.'
    : 'This file cannot be played here, but it can be saved.')
  $('resetBtn').disabled = isUnchanged()
  const facts = [t('Length: {time}', { time: clock(edit.duration / edit.speed) })]
  if (edit.video) {
    const cropped = turnedSize().map((n, i) => n * [edit.crop.w, edit.crop.h][i])
    const shrink = Math.min(1, (edit.wanted.height ?? Infinity) / Math.min(...cropped))
    // The marks keep "wide x high" in this order in Arabic.
    facts.unshift(`\u2066${cropped.map((n) => Math.floor((n * shrink) / 2 + 0.01) * 2).join(' × ')}\u2069`)
  }
  $('editFacts').textContent = facts.join(dot())
  $('editFormat').textContent = t('It will be saved as {format}. You can change this on the main screen.', { format: nameOf(edit.wanted.format) })
  if ($('editMessage').dataset.text) sayEdit($('editMessage').dataset.text)
  editView.show()
  layEdit()
}

// Puts the picture in the middle of the screen as large as it fits, turned as it will be.
function layEdit() {
  if (!edit?.video) return
  const [w, h] = turnedSize()
  const scale = Math.min($('editScreen').clientWidth / w, $('editScreen').clientHeight / h)
  $('frame').style.width = `${w * scale}px`
  $('frame').style.height = `${h * scale}px`
  for (const el of [$('editPlayer'), $('editStill')]) {
    el.style.width = `${edit.width * scale}px`
    el.style.height = `${edit.height * scale}px`
    el.style.transform = `translate(-50%, -50%) scale(${edit.mirror ? -1 : 1}, ${edit.flip ? -1 : 1}) rotate(${edit.turns * 90}deg)`
  }
  const { x, y, w: cw, h: ch } = edit.crop
  Object.assign($('crop').style, { left: `${x * 100}%`, top: `${y * 100}%`, width: `${cw * 100}%`, height: `${ch * 100}%` })
}
new ResizeObserver(layEdit).observe($('editScreen'))

// ---- Turning and flipping. What is seen changes, so the crop moves along. ----

function change(what) {
  Object.assign(edit, what)
  sayEdit('')
  showEdit()
}
$('rightBtn').addEventListener('click', () => {
  const { x, y, w, h } = edit.crop
  change({ turns: (edit.turns + 1) % 4, mirror: edit.flip, flip: edit.mirror, crop: { x: 1 - y - h, y: x, w: h, h: w } })
})
$('leftBtn').addEventListener('click', () => {
  const { x, y, w, h } = edit.crop
  change({ turns: (edit.turns + 3) % 4, mirror: edit.flip, flip: edit.mirror, crop: { x: y, y: 1 - x - w, w: h, h: w } })
})
$('mirrorBtn').addEventListener('click', () => change({ mirror: !edit.mirror, crop: { ...edit.crop, x: 1 - edit.crop.x - edit.crop.w } }))
$('flipBtn').addEventListener('click', () => change({ flip: !edit.flip, crop: { ...edit.crop, y: 1 - edit.crop.y - edit.crop.h } }))
$('speed').addEventListener('change', () => {
  $('editPlayer').playbackRate = Number($('speed').value)
  change({ speed: Number($('speed').value) })
})
$('resetBtn').addEventListener('click', () => {
  $('speed').value = '1'
  $('editPlayer').playbackRate = 1
  change(UNCHANGED)
  $('editPlayBtn').focus()
})

// ---- Cropping ----

const LEAST = 0.05
const between = (n, least, most) => Math.min(Math.max(n, least), most)

// Moves the sides named in `sides` (n, s, w, e), or the whole box, by a part of the picture.
function cropBy(start, sides, dx, dy) {
  let { x, y, w, h } = start
  if (!sides) {
    x = between(x + dx, 0, 1 - w)
    y = between(y + dy, 0, 1 - h)
  }
  if (sides.includes('w')) [x, w] = [between(x + dx, 0, x + w - LEAST), x + w - between(x + dx, 0, x + w - LEAST)]
  if (sides.includes('e')) w = between(w + dx, LEAST, 1 - x)
  if (sides.includes('n')) [y, h] = [between(y + dy, 0, y + h - LEAST), y + h - between(y + dy, 0, y + h - LEAST)]
  if (sides.includes('s')) h = between(h + dy, LEAST, 1 - y)
  change({ crop: { x, y, w, h } })
}

$('crop').addEventListener('pointerdown', (e) => {
  if (e.button !== 0) return
  e.preventDefault()
  $('crop').focus({ focusVisible: false })
  const sides = e.target.dataset.sides ?? ''
  const start = edit.crop
  const frame = $('frame').getBoundingClientRect()
  $('crop').setPointerCapture(e.pointerId)
  const drag = (m) => cropBy(start, sides, (m.clientX - e.clientX) / frame.width, (m.clientY - e.clientY) / frame.height)
  const stop = () => {
    $('crop').removeEventListener('pointermove', drag)
    $('crop').removeEventListener('lostpointercapture', stop)
  }
  $('crop').addEventListener('pointermove', drag)
  $('crop').addEventListener('lostpointercapture', stop)
})
// The arrow keys move the box, and with Shift they move its right and lower side.
$('crop').addEventListener('keydown', (e) => {
  const step = { ArrowLeft: [-0.01, 0], ArrowRight: [0.01, 0], ArrowUp: [0, -0.01], ArrowDown: [0, 0.01] }[e.key]
  if (!step) return
  e.preventDefault()
  cropBy(edit.crop, e.shiftKey ? 'se' : '', ...step)
})

$('editBackBtn').addEventListener('click', closeEdit)
$('editSaveBtn').addEventListener('click', () => {
  if (isUnchanged()) return sayEdit('Change something first.')
  const { path, turns, mirror, flip, crop, speed, wanted: now } = edit
  const fix = { turns, mirror, flip, crop: isCropped() ? crop : null, speed }
  closeEdit()
  addEdit(path, fix, now)
})
