// How a video is recognized: its number, its color and a picture of it, the same everywhere in the app.
const IDENTS = ['#0f6e56', '#534ab7', '#993556', '#185fa5', '#854f0b', '#3b6d11', '#a32d2d', '#5e5e5e']
const numbers = new Map() // by path
const looksOf = new Map() // by path: { url, duration, video } once it was looked at

const fileName = (path) => path.split(/[\\/]/).pop()

// Every video that is on the list or in the movie.
function knownPaths() {
  const paths = files.flatMap((f) => [faceOf(f), ...(f.merge ?? []), ...(f.movie ?? []).map((p) => p.path), ...(f.tops ?? []).filter((top) => top.kind === 'video').map((top) => top.path)])
  return new Set([...paths, ...Object.keys(movie?.looks ?? {})].filter(Boolean))
}
// A video keeps its number as long as it is there.
function numberOf(path) {
  if (!numbers.has(path)) {
    const used = new Set(numbers.values())
    let n = 1
    while (used.has(n)) n++
    numbers.set(path, n)
  }
  return numbers.get(path)
}
const colorOf = (path) => IDENTS[(numberOf(path) - 1) % IDENTS.length]
function forgetFaces() {
  const known = knownPaths()
  for (const path of numbers.keys()) if (!known.has(path)) numbers.delete(path)
  for (const [path, look] of looksOf) {
    if (known.has(path)) continue
    if (look.url) URL.revokeObjectURL(look.url)
    looksOf.delete(path)
  }
}

// A small picture of a file. `icon` stands for something made of several files.
function makeFace(path, icon) {
  const make = (tag, className) => Object.assign(document.createElement(tag), { className })
  const face = make('span', 'face'), sign = make('span', 'sign'), number = make('b', 'number'), length = make('span', 'long')
  face.dataset.path = path
  if (icon) {
    setIcon(number, icon)
    face.dataset.many = 'yes'
  }
  const img = Object.assign(make('img', ''), { alt: '', hidden: true, draggable: false })
  face.append(sign, img, number, length)
  showFace(face)
  drawFaces()
  return face
}
function showFace(face) {
  const { path, many } = face.dataset, look = looksOf.get(path)
  const [sign, img, number, length] = face.children
  face.style.setProperty('--ident', many ? 'var(--accent)' : colorOf(path))
  if (!many) number.textContent = numberOf(path)
  setIcon(sign, look && look.video === false ? 'music' : 'video')
  if (look?.url && img.src !== look.url) img.src = look.url
  img.hidden = !look?.url
  length.textContent = !many && look?.duration ? clock(look.duration) : ''
}

let facing = false
async function drawFaces() {
  if (facing) return
  facing = true
  // Everything that is shown in one go is there by then.
  await null
  let face
  while ((face = [...document.querySelectorAll('.face')].find((f) => !looksOf.has(f.dataset.path)))) {
    const { path } = face.dataset, look = {}
    looksOf.set(path, look)
    const known = await window.api.details(path)
    if (!known.error) {
      Object.assign(look, { duration: known.value.duration, video: known.value.video })
      // The first moment of a video is often black.
      const r = look.video ? await window.api.still(path, Math.min(2, look.duration / 4)) : { error: true }
      if (!r.error && looksOf.get(path) === look) look.url = URL.createObjectURL(new Blob([r.value], { type: 'image/jpeg' }))
    }
    for (const f of document.querySelectorAll('.face')) if (f.dataset.path === path) showFace(f)
  }
  facing = false
}
