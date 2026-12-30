// The subtitles screen: add subtitles to a video, burn them into the picture, or save those inside it as a file.
let subs = null // { path, duration, video, subtitles, choices, chosen, wanted }
// A choice is a file or a track inside the video: { file or track, name, lines (null while reading), error }
const subsView = makeViewer({ player: $('subsPlayer'), still: $('subsStill'), seek: $('subsSeek'), play: $('subsPlayBtn'), now: $('subsNow') }, () => showSubs(), () => showWords())

function saySubs(text) {
  $('subsMessage').textContent = t(($('subsMessage').dataset.text = text))
  $('subsMessage').hidden = !text
}

async function openSubs(path, own) {
  const now = wanted(own)
  if (!now) return
  const file = await lookAt(path)
  if (!file) return
  if (!file.video) {
    say('Subtitles need a video.')
    return $('message').scrollIntoView({ block: 'nearest' })
  }
  const choices = file.subtitles.filter((s) => s.text).map((s) => ({ track: s.index, language: s.language, title: s.title, lines: null }))
  subs = { ...file, choices, chosen: null, wanted: now }
  $('subsName').textContent = $('subsName').title = path.split(/[\\/]/).pop()
  $('home').hidden = true
  $('subs-screen').hidden = false
  subsView.open(subs)
  saySubs('')
  if (choices.length) choose(choices[0])
  showSubs()
  $('subsPlayBtn').focus()
}

function closeSubs() {
  subs = null
  subsView.close()
  // Stops reading a long video.
  window.api.lines('', {})
  $('subs-screen').hidden = true
  $('home').hidden = false
}

// "Arabic", "Arabic (for the deaf)" or "Subtitles 2".
function nameOfTrack({ language: code, title }, n) {
  let name = ''
  try {
    name = code && new Intl.DisplayNames([language], { type: 'language' }).of(code)
  } catch {}
  return name && title ? `${name} (${title})` : name || title || t('Subtitles {n}', { n })
}

const source = (choice) => (choice.file ? { file: choice.file } : { track: choice.track })
const way = () => document.querySelector('[name="way"]:checked').value

// Uses these subtitles, and reads them to show them over the video.
async function choose(choice) {
  subs.chosen = choice
  document.querySelector(`[name="way"][value="${choice.file ? 'add' : 'save'}"]`).checked = true
  showSubs()
  if (choice.lines) return
  const r = await window.api.lines(subs.path, source(choice))
  // Something else was chosen in the meantime.
  if (subs?.chosen !== choice) return
  choice.lines = r.value ?? []
  if (r.error) saySubs((choice.error = r.error))
  showSubs()
}

function showSubs() {
  if (!subs) return
  const { choices, chosen } = subs
  $('subsNote').hidden = subsView.plays
  $('subsNote').textContent = t('This video cannot be played here, so you see still pictures. Move the slider to look through it.')
  $('words').replaceChildren(...choices.map((c, i) => new Option(c.file ? c.file.split(/[\\/]/).pop() : nameOfTrack(c, i + 1), i, false, c === chosen)))
  $('words').hidden = !choices.length
  $('noWords').hidden = !!choices.length
  $('noWords').textContent = t(subs.subtitles.length
    ? 'The subtitles inside this video are pictures, so they cannot be used here.'
    : 'There are no subtitles inside this video.')
  $('ways').hidden = !chosen
  $('addWay').hidden = !chosen?.file
  $('saveWay').hidden = !!chosen?.file
  $('subsFormat').hidden = !chosen || way() === 'save'
  $('subsFormat').textContent = t('It will be saved as {format}. You can change this on the main screen.', { format: nameOf(subs.wanted.format) })
  if ($('subsMessage').dataset.text) saySubs($('subsMessage').dataset.text)
  subsView.show()
}

// What is said now, over the picture.
function showWords() {
  if (!subs) return
  const { chosen } = subs
  const said = chosen?.lines?.filter((l) => l.start <= subsView.at && subsView.at < l.end).map((l) => l.text.replace(/<[^>]*>|\{\\[^}]*\}/g, '')).join('\n')
  const text = chosen && !chosen.lines ? t('Reading...') : said ?? ''
  if ($('said').textContent !== text) $('said').textContent = text
}

$('words').addEventListener('change', () => {
  saySubs('')
  const choice = subs.choices[$('words').value]
  choose(choice)
  if (choice.error) saySubs(choice.error)
})
function addWords(file) {
  let choice = subs.choices.find((c) => c.file === file)
  // It may have been corrected since it was read.
  if (choice) Object.assign(choice, { lines: null, error: '' })
  else subs.choices.push((choice = { file, lines: null }))
  saySubs('')
  return choose(choice)
}
$('wordsBtn').addEventListener('click', async () => {
  const r = await window.api.chooseSubtitles()
  if (!subs) return
  if (r.error) saySubs(r.error)
  else if (r.value) addWords(r.value)
})
for (const el of document.querySelectorAll('[name="way"]')) {
  el.addEventListener('change', () => {
    saySubs('')
    showSubs()
  })
}

$('subsBackBtn').addEventListener('click', closeSubs)
$('subsSaveBtn').addEventListener('click', () => {
  const { path, chosen, wanted: now } = subs
  if (!chosen) return saySubs('Choose subtitles first.')
  if (chosen.error) return saySubs(chosen.error)
  const how = way()
  if (how !== 'save' && !VIDEO.includes(now.format)) return saySubs('Choose a video format on the main screen first.')
  if (how === 'add' && ['avi', 'wmv', 'gif'].includes(now.format)) {
    return saySubs('This format cannot hold subtitles. Burn them into the picture, or choose MP4, MKV, MOV or WebM on the main screen.')
  }
  closeSubs()
  addSubtitles(path, source(chosen), how, now)
})
