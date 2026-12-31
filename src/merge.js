// The merge screen: put files in order and join them into one.
let merging = null // { files: [{ path, duration, video, sound, error }], wanted }

function sayMerge(text) {
  $('mergeMessage').textContent = t(($('mergeMessage').dataset.text = text))
  $('mergeMessage').hidden = !text
}

function openMerge() {
  const now = wanted()
  if (!now) return
  const opened = (merging = { files: files.filter((f) => f.state === 'ready' && f.picked).map((f) => ({ path: f.path })), wanted: now })
  $('home').hidden = true
  $('merge').hidden = false
  sayMerge('')
  showMerge()
  $('mergeSaveBtn').focus()
  measure(opened)
}

// Looks at the files one by one, to show how long they are and which cannot be used.
async function measure(opened) {
  for (const file of [...opened.files]) {
    if (merging !== opened) return
    const r = await window.api.details(file.path)
    if (r.error) file.error = r.error
    else Object.assign(file, r.value)
    if (merging === opened) showMerge()
  }
}

function closeMerge() {
  merging = null
  $('merge').hidden = true
  $('home').hidden = false
}

// The picture is only needed once, but every file needs sound when only sound is saved.
const wrong = (file) => file.error ?? (file.duration && !isVideo() && !file.sound ? 'This file has no sound.' : null)

function showMerge() {
  if (!merging) return
  const list = merging.files
  $('order').replaceChildren(...list.map((file, i) => {
    const make = (tag, className, text) => Object.assign(document.createElement(tag), { className, textContent: text })
    const row = make('li', 'item', '')
    const name = make('span', 'name', file.path.split(/[\\/]/).pop())
    name.dir = 'auto'
    name.title = file.path
    const problem = wrong(file)
    const state = make('span', `state ${problem ? 'error' : 'muted'}`, problem ? t(problem) : file.duration ? clock(file.duration) : t('Reading...'))
    const actions = make('div', 'actions', '')
    const button = (icon, label, disabled, action) => {
      const b = iconButton(icon, label, action)
      b.disabled = disabled
      b.dataset.action = label
      actions.append(b)
    }
    button('arrow-up', 'Move up', i === 0, () => move(i, i - 1, 'Move up'))
    button('arrow-down', 'Move down', i === list.length - 1, () => move(i, i + 1, 'Move down'))
    button('x', 'Leave out', false, () => { list.splice(i, 1); sayMerge(''); showMerge() })
    const about = make('div', 'about', ''), second = make('div', 'second', '')
    second.append(actions, state)
    about.append(name, second)
    row.append(makeFace(file.path), about)
    return row
  }))
  const known = list.every((f) => f.duration)
  $('total').textContent = known && list.length ? t('Length: {time}', { time: clock(list.reduce((sum, f) => sum + f.duration, 0)) }) : ''
  $('mergeNote').textContent = t('It will be saved as {format}. You can change this on the main screen.', { format: nameOf(merging.wanted.format) })
  // Until every file was looked at, it is not known whether they can be merged.
  $('mergeSaveBtn').disabled = list.some((f) => !f.duration && !f.error)
  if ($('mergeMessage').dataset.text) sayMerge($('mergeMessage').dataset.text)
}

function move(from, to, label) {
  const list = merging.files
  list.splice(to, 0, ...list.splice(from, 1))
  showMerge()
  // The keyboard stays on the file that moved, so that it can be moved again.
  const buttons = [...$('order').children[to].querySelectorAll('button')]
  const same = buttons.find((b) => b.dataset.action === label)
  ;(same.disabled ? buttons.find((b) => !b.disabled) : same).focus()
}

$('mergeBtn').addEventListener('click', openMerge)
$('mergeBackBtn').addEventListener('click', closeMerge)
$('mergeSaveBtn').addEventListener('click', () => {
  const { files: list, wanted: now } = merging
  if (list.length < 2) return sayMerge('Merging needs at least two files.')
  if (list.some(wrong)) return sayMerge('Leave out the files marked in red.')
  if (isVideo() && !list.some((f) => f.video)) return sayMerge('None of these files has video. Choose an audio format.')
  closeMerge()
  addMerge(list.map((f) => f.path), now)
})
