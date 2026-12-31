// The View menu: what is shown on each screen, and what is hidden.
const PANELS = {
  home: [['choices', 'Format and quality'], ['faces', 'Pictures of the videos'], ['foot', 'Folder for saving']],
  movie: [['videos', 'Videos'], ['settings', 'Settings'], ['timeline', 'Timeline'], ['foot', 'Folder for saving']],
  others: [['foot', 'Folder for saving']]
}
const hiddenPanels = new Set()
const screenNow = () => document.querySelector('main:not([hidden])')?.id ?? 'home'

function showPanels() {
  for (const name of new Set(Object.values(PANELS).flat().map(([name]) => name))) document.body.classList.toggle(`no-${name}`, hiddenPanels.has(name))
  if (movie) layTimeline()
}
function setPanel(name, seen) {
  if (seen === !hiddenPanels.has(name)) return
  hiddenPanels[seen ? 'delete' : 'add'](name)
  showPanels()
  keep('hidden', [...hiddenPanels].join())
}

$('viewMenu').addEventListener('beforetoggle', (e) => {
  if (e.newState !== 'open') return
  $('viewMenu').replaceChildren(...(PANELS[screenNow()] ?? PANELS.others).map(([name, text]) => {
    const b = Object.assign(document.createElement('button'), { type: 'button', role: 'menuitemcheckbox', ariaChecked: String(!hiddenPanels.has(name)) })
    const word = Object.assign(document.createElement('span'), { textContent: t(text) })
    setIcon(b, 'check')
    b.append(word)
    // It stays open, to choose several things.
    b.addEventListener('click', () => {
      setPanel(name, hiddenPanels.has(name))
      b.ariaChecked = String(!hiddenPanels.has(name))
    })
    return b
  }))
  const r = $('viewBtn').getBoundingClientRect()
  $('viewMenu').style.left = `${r.left}px`
  $('viewMenu').style.top = `${r.bottom + 4}px`
})

// The name of what is open, beside the menu.
function showTitle() {
  const file = { cut, edit, 'sound-screen': sound, 'subs-screen': subs }[screenNow()]
  $('title').textContent = $('title').title = file ? fileName(file.path) : t({ merge: 'Merge into one file', movie: 'Movie' }[screenNow()] ?? 'MMBasicStudio')
}
const watcher = new MutationObserver(showTitle)
for (const el of document.querySelectorAll('main')) watcher.observe(el, { attributes: true, attributeFilter: ['hidden'] })
