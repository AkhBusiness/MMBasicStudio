// The cut screen: watch a file, mark a start and an end, save that part. The movie screen uses it too, to
// choose a part: `use` then says what to do with it, and `at` where in the movie it goes.
let cut = null // { path, duration, video, start, end, use: { start, end, save, at, done } or undefined }
const cutView = makeViewer({ player: $('player'), still: $('still'), seek: $('seek'), play: $('playBtn'), now: $('now') }, () => showCut())

// "1:02:03.5", "2:03" or "123" in seconds, or NaN.
function readTime(text) {
  text = plainNumber(text)
  return /^(\d+:){0,2}\d+(\.\d*)?$/.test(text) ? text.split(':').reduce((sum, n) => sum * 60 + Number(n), 0) : NaN
}

function sayCut(text) {
  $('cutMessage').textContent = t(($('cutMessage').dataset.text = text))
  $('cutMessage').hidden = !text
}

async function openCut(path) {
  const file = await lookAt(path)
  if (file) showCutScreen(file)
}

function showCutScreen(file, use) {
  const { path } = file
  cut = { ...file, start: use?.start ?? 0, end: use?.end ?? file.duration, use }
  $('placeRow').hidden = use?.at === undefined
  document.querySelector('[name="place"][value="push"]').checked = true
  $('saveBtn').textContent = t(($('saveBtn').dataset.t = use?.save ?? 'Save the part'))
  $('cutName').textContent = $('cutName').title = path.split(/[\\/]/).pop()
  $('home').hidden = $('movie').hidden = true
  $('cut').hidden = false
  cutView.open(file)
  sayCut('')
  $('from').value = exactClock(cut.start)
  $('to').value = exactClock(cut.end)
  if (cut.start) cutView.goTo(cut.start)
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
  $('length').textContent = t('Length: {time}', { time: exactClock(Math.max(0, cut.end - cut.start)) })
  $('marked').style.left = `${(cut.start / cut.duration) * 100}%`
  $('marked').style.width = `${(Math.max(0, cut.end - cut.start) / cut.duration) * 100}%`
  if ($('cutMessage').dataset.text) sayCut($('cutMessage').dataset.text)
  cutView.show()
}

$('playPartBtn').addEventListener('click', () => {
  if (cut.end > cut.start) cutView.play(cut.start, cut.end)
  else sayCut('The end must be after the start.')
})

// ---- Marking ----

function mark(which, at) {
  cut[which] = Math.min(at, cut.duration)
  $('from').value = exactClock(cut.start)
  $('to').value = exactClock(cut.end)
  sayCut('')
  showCut()
}
$('fromBtn').addEventListener('click', () => {
  if (cutView.at >= cut.end) cut.end = cut.duration
  mark('start', cutView.at)
})
$('toBtn').addEventListener('click', () => {
  if (cutView.at <= cut.start) cut.start = 0
  mark('end', cutView.at)
})
for (const [id, which] of [['from', 'start'], ['to', 'end']]) {
  $(id).addEventListener('change', () => {
    const at = readTime($(id).value)
    if (Number.isNaN(at)) {
      $(id).value = exactClock(cut[which])
      return sayCut('Type a time such as 1:25.')
    }
    mark(which, at)
    cutView.pause()
    cutView.goTo(cut[which])
  })
}

$('backBtn').addEventListener('click', closeCut)
$('saveBtn').addEventListener('click', () => {
  if (cut.end <= cut.start) return sayCut('The end must be after the start.')
  const { path, start, end, use } = cut
  closeCut()
  if (use) use.done({ start, end }, document.querySelector('[name="place"]:checked').value === 'cover')
  else addPart(path, { start, end })
})
