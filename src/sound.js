// The sound screen: volume, even loudness, no sound, another sound or added music.
let sound = null // { path, duration, video, sound, music: { path, duration, silent } or null, wanted }
const soundView = makeViewer({ player: $('soundPlayer'), still: $('soundStill'), seek: $('soundSeek'), play: $('soundPlayBtn'), now: $('soundNow') }, () => showSound())
const music = $('musicPlayer')

function saySound(text) {
  $('soundMessage').textContent = t(($('soundMessage').dataset.text = text))
  $('soundMessage').hidden = !text
}

async function openSound(path, own) {
  const now = wanted(own)
  if (!now) return
  const file = await lookAt(path)
  if (!file) return
  const problem = isGif(now.format) ? 'A GIF has no sound. Choose another format.' : isVideo(now.format) && !file.video ? 'This file has no video. Choose an audio format.' : ''
  if (problem) {
    say(problem)
    return $('message').scrollIntoView({ block: 'nearest' })
  }
  sound = { ...file, video: file.video && isVideo(now.format), music: null, wanted: now }
  $('soundName').textContent = $('soundName').title = path.split(/[\\/]/).pop()
  $('keepSound').checked = true
  $('evenSound').checked = false
  $('ownVolume').value = 100
  $('home').hidden = true
  $('sound-screen').hidden = false
  setUpGains()
  soundView.open(sound)
  saySound('')
  showSound()
  $('soundPlayBtn').focus()
}

function closeSound() {
  sound = null
  soundView.close()
  dropMusic()
  $('sound-screen').hidden = true
  $('home').hidden = false
}

const keepsOwn = () => sound.sound && $('keepSound').checked
const volumeOf = (id) => Number($(id).value) / 100
const repeats = () => $('repeatMusic').checked && sound.music?.duration < sound.duration

function showSound() {
  if (!sound) return
  $('soundScreen').hidden = !sound.video
  $('soundNote').hidden = soundView.plays
  $('soundNote').textContent = t(sound.video
    ? 'This video cannot be played here, so you see still pictures. Move the slider to look through it.'
    : 'This file cannot be played here, but it can be saved.')
  $('noOwn').hidden = sound.sound
  $('own').hidden = !sound.sound
  // Without a picture, taking the sound out would leave nothing.
  $('keepRow').hidden = !sound.video
  $('ownVolume').disabled = $('evenSound').disabled = !$('keepSound').checked
  $('ownPercent').textContent = `${$('ownVolume').value}%`
  $('evenNote').hidden = !$('evenSound').checked || !$('keepSound').checked
  $('musicRow').hidden = $('dropMusicBtn').hidden = !sound.music
  $('musicName').textContent = $('musicName').title = sound.music ? sound.music.path.split(/[\\/]/).pop() : ''
  $('musicPercent').textContent = `${$('musicVolume').value}%`
  $('musicNote').hidden = !sound.music?.silent
  $('repeatRow').hidden = !(sound.music?.duration < sound.duration)
  $('soundFormat').textContent = t('It will be saved as {format}. You can change this on the main screen.', { format: nameOf(sound.wanted.format) })
  if ($('soundMessage').dataset.text) saySound($('soundMessage').dataset.text)
  soundView.show()
  setGains()
}

// ---- Listening. The player itself cannot play louder than 100%. ----

let context, ownGain, musicGain
function setUpGains() {
  if (context) return
  context = new AudioContext()
  const through = (player) => {
    const gain = context.createGain()
    context.createMediaElementSource(player).connect(gain).connect(context.destination)
    return gain
  }
  ownGain = through($('soundPlayer'))
  musicGain = through(music)
}
function setGains() {
  ownGain.gain.value = keepsOwn() ? volumeOf('ownVolume') : 0
  musicGain.gain.value = volumeOf('musicVolume')
}

// Keeps the music at the same place as the file.
function follow() {
  if (!sound?.music) return
  const at = $('soundPlayer').currentTime
  const over = !repeats() && at >= sound.music.duration
  const place = repeats() ? at % sound.music.duration : at
  if ($('soundPlayer').paused || $('soundPlayer').seeking || over) return music.pause()
  if (Math.abs(music.currentTime - place) > 0.25) music.currentTime = place
  // Files that cannot be played here are still saved.
  if (music.paused) music.play().catch(() => {})
}
for (const event of ['play', 'pause', 'seeking', 'seeked', 'timeupdate', 'ended']) $('soundPlayer').addEventListener(event, follow)
$('soundPlayer').addEventListener('play', () => context.resume())

// ---- The added sound ----

music.addEventListener('error', () => {
  if (!sound?.music || !music.hasAttribute('src')) return
  sound.music.silent = true
  showSound()
})

function dropMusic() {
  music.pause()
  music.removeAttribute('src')
  music.load()
  if (sound) sound.music = null
}

async function addMusic(path) {
  const opened = sound
  const r = await window.api.details(path)
  if (sound !== opened) return
  if (r.error || !r.value.sound) return saySound(r.error ?? 'The added file has no sound.')
  dropMusic()
  sound.music = { path, duration: r.value.duration }
  $('musicVolume').value = 100
  $('repeatMusic').checked = true
  music.src = window.api.playable(path)
  saySound('')
  showSound()
  follow()
}
$('musicBtn').addEventListener('click', async () => {
  const r = await window.api.chooseSound()
  if (!sound) return
  if (r.error) saySound(r.error)
  else if (r.value) addMusic(r.value)
})
$('dropMusicBtn').addEventListener('click', () => {
  dropMusic()
  saySound('')
  showSound()
  $('musicBtn').focus()
})

for (const id of ['keepSound', 'evenSound', 'ownVolume', 'musicVolume', 'repeatMusic']) {
  $(id).addEventListener('input', () => {
    saySound('')
    showSound()
    follow()
  })
}

$('soundBackBtn').addEventListener('click', closeSound)
$('soundSaveBtn').addEventListener('click', () => {
  const { path, wanted: now } = sound
  const mix = {
    keep: $('keepSound').checked,
    volume: volumeOf('ownVolume'),
    even: $('evenSound').checked,
    music: sound.music && { file: sound.music.path, volume: volumeOf('musicVolume'), repeat: repeats() }
  }
  if (!mix.music && (!sound.sound || (mix.keep && mix.volume === 1 && !mix.even))) return saySound('Change something first.')
  closeSound()
  addSound(path, mix, now)
})
