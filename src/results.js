// What was made stays in the app until it is saved in the folder. On the list it can be changed, converted
// and used like any other file. Here it is saved, and nothing that is not saved is lost without asking.
const isText = (path) => /\.(srt|ass|ssa|vtt)$/i.test(path ?? '')
// What a row stands for now: what was made of it, or the file itself.
const fileOf = (f) => (f.state === 'done' ? f.out : f.path)
// What its picture shows. Saved subtitles have none of their own.
const faceOf = (f) => (f.out && !isText(f.out) ? f.out : f.path)
// Whether it can be changed, merged or put in a movie.
const isUsable = (f) => f.state === 'ready' || (f.state === 'done' && !isText(f.out))
const isUnsaved = (f) => f.state === 'done' && !!f.unsaved

// ---- Asking ----

// Shows some lines and buttons, and gives the button that was pressed. The first one is also for Escape.
function ask(title, lines, buttons) {
  const box = $('ask')
  // The keys are for the question, not for the screen behind it.
  box.onkeydown = (e) => e.stopPropagation()
  $('askTitle').textContent = title
  $('askText').replaceChildren(...lines.map((text) => Object.assign(document.createElement('p'), { className: 'say', textContent: text })))
  return new Promise((done) => {
    const answer = (i) => {
      box.oncancel = null
      box.close()
      done(i)
    }
    $('askButtons').replaceChildren(...buttons.map((text, i) => {
      const b = Object.assign(document.createElement('button'), { type: 'button', textContent: text, className: i === 1 ? 'primary' : '' })
      b.addEventListener('click', () => answer(i))
      return b
    }))
    box.oncancel = (e) => { e.preventDefault(); answer(0) }
    box.showModal()
    $('askButtons').firstChild.focus()
  })
}
const countUnsaved = (list) => t('Not saved in your folder yet: {count}', { count: list.filter(isUnsaved).length })

// ---- Saving ----

// Everything that says where files are, to find and change a path in it.
const PLACES = ['path', 'base', 'out', 'movie', 'tops', 'merge', 'mix', 'words', 'prev']
const needs = (f, path) => JSON.stringify(PLACES.map((p) => f[p])).includes(JSON.stringify(path))
function movePath(f, from, to) {
  const [a, b] = [from, to].map((p) => JSON.stringify(p))
  for (const p of PLACES) if (f[p] && needs({ [p]: f[p] }, from)) f[p] = JSON.parse(JSON.stringify(f[p]).replaceAll(a, () => b))
}
// The same video goes on under another name, with its number and picture.
function keepFace(from, to) {
  for (const known of [numbers, looksOf]) {
    if (!known.has(from) || known.has(to)) continue
    known.set(to, known.get(from))
    known.delete(from)
  }
}

// Nothing else begins meanwhile, because files move.
let savingNow = null
async function saveFiles(list) {
  let finish, problem = ''
  savingNow = new Promise((done) => { finish = done })
  $('busy').showModal()
  for (const file of list) {
    const from = file.out
    // What is being made now, or is open on another screen, still needs the file where it is.
    const stay = $('home').hidden || files.some((f) => f.state === 'active' && needs(f, from))
    const r = await window.api.saveResult(from, stay)
    if (r.error) {
      problem = r.error
      break
    }
    if (stay) file.out = r.value
    else {
      for (const f of files) movePath(f, from, r.value)
      keepFace(from, r.value)
    }
    file.unsaved = false
    file.picked = false
  }
  $('busy').close()
  savingNow = null
  finish()
  say(problem)
  files.forEach(showFile)
  showList()
  return !problem
}
$('saveFilesBtn').addEventListener('click', () => saveFiles(files.filter((f) => f.picked && isUnsaved(f))))

// Taking something off the list that is nowhere else has to be meant.
async function removeFiles(list) {
  if (list.some(isUnsaved) && !(await ask(t('Remove without saving?'), [countUnsaved(list), t('What is not saved will be deleted.')], [t('Back'), t('Remove')]))) return
  list.forEach(remove)
}

// ---- Closing the window ----

function isChanging() {
  if (edit) return !isUnchanged()
  if (cut && !cut.use) return cut.parts.length > 1 || cut.parts[0].start > 0 || cut.parts[0].end < cut.duration
  if (sound) return !!sound.music || !$('keepSound').checked || $('evenSound').checked || $('ownVolume').value !== '100'
  if (subs) return !!subs.chosen?.file
  return !!merging
}
let listStays = true // whether the list is still there the next time
let closing = false
async function closeApp() {
  window.api.closingSeen()
  if (closing || savingNow) return
  closing = true
  const unsaved = files.filter(isUnsaved), lines = []
  if (unsaved.length) lines.push(countUnsaved(unsaved))
  if (files.some(isGoing)) lines.push(t('Something is still being made. Closing stops it.'))
  if (isChanging()) lines.push(t('What you are changing now is not saved.'))
  // A movie is on the list as soon as it is changed.
  if (files.some((f) => f.movie && f.touched && f.state === 'stopped')) lines.push(t(listStays ? 'A movie is not finished. It stays on the list.' : 'What you are changing now is not saved.'))
  if (unsaved.length) lines.push(t(listStays ? 'If you close without saving, they stay in the app for the next time.' : 'If you close without saving, they are lost.'))
  const buttons = [t('Back'), unsaved.length && t('Save all and close'), t('Close without saving')].filter(Boolean)
  const open = $('ask').open
  const answer = !lines.length ? buttons.length - 1 : open ? 0 : await ask(t('You have unsaved work'), lines, buttons)
  if (answer && (answer === buttons.length - 1 || (await saveFiles(files.filter(isUnsaved))))) {
    // What was just saved has to be on the kept list too.
    await keepNow()
    return window.api.closeWindow()
  }
  closing = false
}
window.api.onClosing(closeApp)
