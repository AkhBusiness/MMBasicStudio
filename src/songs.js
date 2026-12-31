// Sounds that play along with a movie. They are kept with what lies on top, in `movie.tops`:
// { id, kind: 'sound', path, from, to, start, volume, fadeIn, fadeOut }, with 1 for as loud as it is.
const isSong = (top) => top.kind === 'sound'
// A small video or a sound: it only lasts as long as its file.
const isTimed = (top) => top.kind === 'video' || isSong(top)
const lookOfTop = (top) => (isSong(top) ? movie.songs : movie.looks)[top.path]

// Fades that do not fit into its time are made shorter.
function fadesOf(top, lasts) {
  const fit = Math.min(1, lasts / (top.fadeIn + top.fadeOut || 1))
  return [top.fadeIn * fit, top.fadeOut * fit]
}

// What the app needs to save them. `file` is the movie on the list.
function readySongs(file) {
  const total = lasting(file.movie)
  return (file.tops ?? []).filter(isSong).flatMap((top) => {
    const [from, to] = timeOfTop(top, total)
    if (!(to - from > 0.01)) return []
    const [fadeIn, fadeOut] = fadesOf(top, to - from)
    return { path: top.path, from, to, start: top.start, volume: top.volume, fadeIn, fadeOut }
  })
}

async function addSong(path) {
  if (!movie) return
  stop()
  if (!path) {
    const r = await window.api.chooseSound()
    if (r.error) return sayMovie(r.error)
    path = r.value
  }
  if (!path || !movie) return
  const look = movie.songs[path] ?? (await lookAt(path))
  if (!movie) return
  if (!look?.sound) return sayMovie(look ? 'This file has no sound.' : message)
  movie.songs[path] = look
  addTop('sound', look.duration, { path, start: 0, volume: 1, fadeIn: 0, fadeOut: 0 })
}

// ---- Listening ----

const songPlayers = new Map() // by id: { el, gain, path, silent }

function playerOf(top) {
  let player = songPlayers.get(top.id)
  if (player?.path === top.path) return player
  dropPlayer(top.id)
  setUpGains()
  // crossorigin lets the page change how loud it plays.
  const el = Object.assign(new Audio(), { crossOrigin: 'anonymous', preload: 'auto', src: window.api.playable(top.path) })
  const gain = context.createGain()
  context.createMediaElementSource(el).connect(gain).connect(context.destination)
  player = { el, gain, path: top.path, silent: false }
  el.addEventListener('error', () => {
    if (songPlayers.get(top.id)?.el !== el) return
    player.silent = true
    showTopPanel()
  })
  songPlayers.set(top.id, player)
  return player
}
function dropPlayer(id) {
  const player = songPlayers.get(id)
  if (!player) return
  songPlayers.delete(id)
  player.el.pause()
  player.el.removeAttribute('src')
  player.gain.disconnect()
}
const dropPlayers = () => [...songPlayers.keys()].forEach(dropPlayer)

// Every sound gets its player, and those that are gone lose theirs.
function readyPlayers() {
  const songs = movie.tops.filter(isSong)
  for (const id of songPlayers.keys()) if (!songs.some((top) => top.id === id)) dropPlayer(id)
  songs.forEach(playerOf)
}

// Plays them at the right time, as loud as they are at that moment.
function playSongs() {
  const { at, tops } = movie, total = lasting(movie.parts)
  for (const top of tops.filter(isSong)) {
    const player = songPlayers.get(top.id)
    if (!player || player.silent) continue
    const { el, gain } = player, [from, to] = timeOfTop(top, total), heard = at >= from - 0.001 && at < to - 0.001
    const place = heard ? top.start + at - from : top.start, off = Math.abs(el.currentTime - place)
    if (!heard || !playing) {
      if (!el.paused) el.pause()
      if (off > 0.03 && !el.seeking) el.currentTime = place
      continue
    }
    const [fadeIn, fadeOut] = fadesOf(top, to - from)
    gain.gain.value = top.volume * Math.min(1, fadeIn ? (at - from) / fadeIn : 1, fadeOut ? (to - at) / fadeOut : 1)
    if (off > 0.25 && !el.seeking) el.currentTime = place
    if (el.paused && !el.ended) {
      context.resume()
      el.play().catch(() => {})
    }
  }
}

// ---- Its settings ----

const FADES = { songIn: 'fadeIn', songOut: 'fadeOut' }
function showSong(top) {
  $('songVolume').value = Math.round(top.volume * 100)
  $('songPercent').textContent = `${Math.round(top.volume * 100)}%`
  for (const [id, name] of Object.entries(FADES)) {
    $(id).value = top[name]
    $(`${id}Time`).textContent = t('{seconds} s', { seconds: top[name] })
  }
  $('songNote').hidden = !songPlayers.get(top.id)?.silent
}
$('songVolume').addEventListener('input', () => editTop({ volume: Number($('songVolume').value) / 100 }, `${movie.top} volume`))
$('songVolume').addEventListener('change', stepDone)
for (const [id, name] of Object.entries(FADES)) {
  $(id).addEventListener('input', () => editTop({ [name]: Number($(id).value) }, `${movie.top} ${name}`))
  $(id).addEventListener('change', stepDone)
}
$('addSongBtn').addEventListener('click', () => addSong())
