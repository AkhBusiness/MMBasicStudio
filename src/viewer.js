// Plays a file on the cut and edit screens. For videos that the page cannot play, it shows still pictures.

// 0:05.25, for marking. clock() is for reading.
function exactClock(s) {
  const all = Math.round(s * 100)
  return `${clock(Math.floor(all / 100))}.${String(all % 100).padStart(2, '0')}`
}

// A player runs on a little before it stands still. Going to the very place where it says it is does
// nothing, and the picture can be one further than that. Going this much further shows the right one.
const SETTLE = 0.0007

let opening = false
// Looks at a file before a screen opens for it. Gives nothing after saying what is wrong with it.
async function lookAt(path) {
  if (opening) return
  opening = true
  const r = await window.api.details(path)
  opening = false
  say(r.error ?? '')
  if (r.error) return void $('message').scrollIntoView({ block: 'nearest' })
  return { path, ...r.value }
}

// `parts` are the elements to use: player, still, seek, play and now.
// `onChange` is called when it starts, stops, or turns out not to be playable, and `onTime` whenever
// another moment is shown.
function makeViewer({ player, still, seek, play: playBtn, now }, onChange, onTime = () => {}) {
  const view = {
    file: null, // { path, duration, video }
    at: 0,
    plays: true,
    open(file) {
      Object.assign(view, { file, at: 0, plays: true })
      seek.max = file.duration
      still.hidden = true
      still.removeAttribute('src')
      player.hidden = false
      player.src = window.api.playable(file.path)
    },
    close() {
      view.file = null
      player.pause()
      player.removeAttribute('src')
      player.load()
    },
    show() {
      playBtn.disabled = !view.plays
      showPlaying(playBtn, !player.paused)
      seek.value = view.at
      seek.ariaValueText = exactClock(view.at)
      now.textContent = `${exactClock(view.at)} / ${exactClock(view.file.duration)}`
      onTime()
    },
    goTo(at) {
      view.at = Math.min(Math.max(at, 0), view.file.duration)
      if (view.plays) player.currentTime = view.at
      else showStill()
      view.show()
    },
    pause: () => player.pause(),
    // With `from` and `to`, only that part.
    play(from, to = null) {
      stopAt = to
      if (from !== undefined) view.goTo(from)
      else if (view.at >= view.file.duration - 0.05) view.goTo(0)
      // Rejected when it is paused or closed before it began. Files that cannot be played give an error event.
      player.play().catch(() => {})
    }
  }
  let stopAt = null

  function follow() {
    if (!view.file || player.paused) return
    if (!player.seeking) {
      view.at = Math.min(player.currentTime, view.file.duration)
      if (stopAt !== null && view.at >= stopAt) {
        player.pause()
        view.at = stopAt
      }
      view.show()
    }
    requestAnimationFrame(follow)
  }
  const changed = () => { if (view.file) onChange() }
  player.addEventListener('play', () => { changed(); follow() })
  player.addEventListener('pause', () => {
    // The place that is marked has to be the picture that is shown.
    if (view.file && view.plays && !player.seeking) {
      if (player.ended) view.at = Math.min(player.currentTime, view.file.duration)
      else view.goTo(stopAt !== null && player.currentTime >= stopAt ? stopAt : player.currentTime + SETTLE)
    }
    changed()
  })
  playBtn.addEventListener('click', () => (player.paused ? view.play() : player.pause()))
  seek.addEventListener('input', () => {
    stopAt = null
    view.goTo(Number(seek.value))
  })

  function cannotPlay() {
    if (!view.file || !view.plays) return
    view.plays = false
    player.pause()
    player.hidden = true
    changed()
    showStill()
  }
  player.addEventListener('error', () => { if (player.hasAttribute('src')) cannotPlay() })
  // Only the sound of this video can be played.
  player.addEventListener('loadedmetadata', () => { if (view.file?.video && !player.videoWidth) cannotPlay() })

  // One picture at a time. While one is being made, only the newest place is remembered.
  let making = false
  async function showStill() {
    if (making || !view.file.video) return
    making = true
    let done
    while (view.file && !view.plays && done !== `${view.file.path} ${view.at}`) {
      const { file, at } = view
      done = `${file.path} ${at}`
      const r = await window.api.still(file.path, Math.min(at, Math.max(0, file.duration - 0.2)))
      // Some places have no picture. The one before it then stays.
      if (r.error || view.file !== file || view.plays) continue
      const old = still.src
      still.src = URL.createObjectURL(new Blob([r.value], { type: 'image/jpeg' }))
      still.hidden = false
      if (old) URL.revokeObjectURL(old)
    }
    making = false
  }
  return view
}
