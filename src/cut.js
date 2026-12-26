// The cut screen: watch a file, mark a start and an end, save that part.
const player = $('player')
let cut = null // { path, duration, video, start, end, at, plays, partOnly }

// 0:05.25, for marking. clock() is for reading.
function exactClock(s) {
  const all = Math.round(s * 100)
  return `${clock(Math.floor(all / 100))}.${String(all % 100).padStart(2, '0')}`
}
// "1:02:03.5", "2:03" or "123" in seconds, or NaN.
function readTime(text) {
  text = plainNumber(text)
  return /^(\d+:){0,2}\d+(\.\d*)?$/.test(text) ? text.split(':').reduce((sum, n) => sum * 60 + Number(n), 0) : NaN
}

function sayCut(text) {
  $('cutMessage').textContent = t(($('cutMessage').dataset.text = text))
  $('cutMessage').hidden = !text
}

let opening = false
async function openCut(path) {
  if (opening) return
  opening = true
  const r = await window.api.details(path)
  opening = false
  say(r.error ?? '')
  if (r.error) return $('message').scrollIntoView({ block: 'nearest' })
  cut = { path, ...r.value, start: 0, end: r.value.duration, at: 0, plays: true, partOnly: false }
  $('seek').max = cut.duration
  $('cutName').textContent = $('cutName').title = path.split(/[\\/]/).pop()
  $('home').hidden = true
  $('cut').hidden = false
  $('still').hidden = true
  $('still').removeAttribute('src')
  player.hidden = false
  player.src = window.api.playable(path)
  sayCut('')
  $('from').value = exactClock(cut.start)
  $('to').value = exactClock(cut.end)
  showCut()
  $('playBtn').focus()
}

function closeCut() {
  cut = null
  player.pause()
  player.removeAttribute('src')
  player.load()
  $('cut').hidden = true
  $('home').hidden = false
}

function showCut() {
  $('cutHint').textContent = t($('cutting').value === 'exact'
    ? 'Begins and ends where you marked. Takes longer, and the quality drops very slightly.'
    : 'The part may begin a few seconds before the start you marked.')
  if (!cut) return
  $('screen').hidden = !cut.video
  // Sound is always cut exactly and without losing quality.
  $('cuttingRow').hidden = !cut.video
  $('playBtn').disabled = $('playPartBtn').disabled = !cut.plays
  $('playBtn').textContent = t(player.paused ? 'Play' : 'Pause')
  $('cutNote').hidden = cut.plays
  $('cutNote').textContent = t(cut.video
    ? 'This video cannot be played here, so you see still pictures. Move the slider to look through it.'
    : 'This file cannot be played here. Type the start and the end.')
  $('length').textContent = t('Length: {time}', { time: exactClock(Math.max(0, cut.end - cut.start)) })
  $('marked').style.left = `${(cut.start / cut.duration) * 100}%`
  $('marked').style.width = `${(Math.max(0, cut.end - cut.start) / cut.duration) * 100}%`
  if ($('cutMessage').dataset.text) sayCut($('cutMessage').dataset.text)
  showTime()
}

function showTime() {
  $('seek').value = cut.at
  $('seek').ariaValueText = exactClock(cut.at)
  $('now').textContent = `${exactClock(cut.at)} / ${exactClock(cut.duration)}`
}

function goTo(at) {
  cut.at = Math.min(Math.max(at, 0), cut.duration)
  if (cut.plays) player.currentTime = cut.at
  else showStill()
  showTime()
}

// ---- Playing ----

function play(partOnly) {
  cut.partOnly = partOnly
  if (partOnly) goTo(cut.start)
  else if (cut.at >= cut.duration - 0.05) goTo(0)
  // Rejected when it is paused or closed before it began. Files that cannot be played give an error event.
  player.play().catch(() => {})
}
function follow() {
  if (!cut || player.paused) return
  if (!player.seeking) {
    cut.at = Math.min(player.currentTime, cut.duration)
    if (cut.partOnly && cut.at >= cut.end) {
      player.pause()
      cut.at = cut.end
    }
    showTime()
  }
  requestAnimationFrame(follow)
}
player.addEventListener('play', () => { showCut(); follow() })
player.addEventListener('pause', showCut)
$('playBtn').addEventListener('click', () => (player.paused ? play(false) : player.pause()))
$('playPartBtn').addEventListener('click', () => {
  if (cut.end > cut.start) play(true)
  else sayCut('The end must be after the start.')
})
$('seek').addEventListener('input', () => {
  cut.partOnly = false
  goTo(Number($('seek').value))
})

// ---- Files that the page cannot play ----

function cannotPlay() {
  if (!cut || !cut.plays) return
  cut.plays = false
  player.pause()
  player.hidden = true
  showCut()
  showStill()
}
player.addEventListener('error', () => { if (player.hasAttribute('src')) cannotPlay() })
// Only the sound of this video can be played.
player.addEventListener('loadedmetadata', () => { if (cut?.video && !player.videoWidth) cannotPlay() })

// One picture at a time. While one is being made, only the newest place is remembered.
let making = false
async function showStill() {
  if (making || !cut.video) return
  making = true
  let done
  while (cut && !cut.plays && done !== `${cut.path} ${cut.at}`) {
    const { path, at, duration } = cut
    done = `${path} ${at}`
    const r = await window.api.still(path, Math.min(at, Math.max(0, duration - 0.2)))
    // Some places have no picture. The one before it then stays.
    if (r.error || cut?.path !== path || cut.plays) continue
    const old = $('still').src
    $('still').src = URL.createObjectURL(new Blob([r.value], { type: 'image/jpeg' }))
    $('still').hidden = false
    if (old) URL.revokeObjectURL(old)
  }
  making = false
}

// ---- Marking ----

function mark(which, at) {
  cut[which] = Math.min(at, cut.duration)
  $('from').value = exactClock(cut.start)
  $('to').value = exactClock(cut.end)
  sayCut('')
  showCut()
}
$('fromBtn').addEventListener('click', () => {
  if (cut.at >= cut.end) cut.end = cut.duration
  mark('start', cut.at)
})
$('toBtn').addEventListener('click', () => {
  if (cut.at <= cut.start) cut.start = 0
  mark('end', cut.at)
})
for (const [id, which] of [['from', 'start'], ['to', 'end']]) {
  $(id).addEventListener('change', () => {
    const at = readTime($(id).value)
    if (Number.isNaN(at)) {
      $(id).value = exactClock(cut[which])
      return sayCut('Type a time such as 1:25.')
    }
    mark(which, at)
    player.pause()
    goTo(cut[which])
  })
}

$('backBtn').addEventListener('click', closeCut)
$('saveBtn').addEventListener('click', () => {
  if (cut.end <= cut.start) return sayCut('The end must be after the start.')
  const { path, start, end } = cut
  closeCut()
  addPart(path, { start, end, exact: $('cutting').value === 'exact' })
})
