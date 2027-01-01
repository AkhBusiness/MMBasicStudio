// The timeline: the parts of the movie and what lies on top of them, as long as they last.
let zoom = 1
const GAP = 10 // on both sides, so that the very start and end can be seen

const pixels = () => movie.scale // how many for one second
const timeAt = (e) => (e.clientX - $('timeInner').getBoundingClientRect().left) / pixels()

function makeBar(className, icon, text) {
  const make = (tag, className, textContent = '') => Object.assign(document.createElement(tag), { className, textContent })
  const b = Object.assign(make('button', className), { type: 'button' })
  const from = make('i', 'edge'), to = make('i', 'edge')
  from.dataset.edge = 'start'
  to.dataset.edge = 'end'
  const head = make('span', 'head'), sign = make('b', 'number')
  if (typeof icon === 'number') sign.textContent = icon
  else setIcon(sign, icon)
  const name = make('span', '', text)
  name.dir = 'auto'
  head.append(sign, name)
  b.append(head, from, to)
  return b
}

function buildParts() {
  $('strip').replaceChildren(...movie.parts.map((part) => {
    const title = part.black ? t('Title screen') : fileName(part.path)
    const b = makeBar('part', part.black ? 'square-letter-t' : numberOf(part.path), title)
    b.style.setProperty('--ident', part.black ? '#000' : colorOf(part.path))
    b.ariaLabel = `${title}, ${clock(lengthOf(part))}`
    for (const [icon, on] of [['transition-right', part.fade], ['snowflake', isFrozen(part)], ['player-track-prev', part.reverse]]) {
      const sign = document.createElement('span')
      setIcon(sign, icon)
      if (on) b.querySelector('.head').lastChild.before(sign)
    }
    // With the mouse, the place that is clicked counts.
    b.addEventListener('click', (e) => { if (!e.detail) goTo(beginOf([...$('strip').children].indexOf(b))) })
    return b
  }))
  showPictures()
}

const TOP_ICONS = { text: 'typography', picture: 'photo', video: 'picture-in-picture', sound: 'music' }
function buildLanes() {
  const bars = (movie.size ? movie.tops : movie.tops.filter(isSong)).map((top) => {
    const b = makeBar('bar', top.kind === 'video' ? numberOf(top.path) : TOP_ICONS[top.kind], nameOfTop(top))
    b.dataset.id = top.id
    b.style.setProperty('--ident', top.kind === 'video' ? colorOf(top.path) : isSong(top) ? '#6b3fa0' : '#2f3a37')
    b.classList.toggle('song', isSong(top))
    b.ariaPressed = String(top.id === movie.top)
    b.ariaLabel = nameOfTop(top)
    b.addEventListener('click', (e) => { if (!e.detail) openTop(top) })
    return b
  })
  // Sounds have their lines under the videos.
  $('lanes').replaceChildren(...bars.filter((b) => !b.matches('.song')))
  $('songs').replaceChildren(...bars.filter((b) => b.matches('.song')))
  layTimeline()
}

const put = (el, from, to) => {
  el.style.left = `${from * pixels()}px`
  el.style.width = `${Math.max(3, (to - from) * pixels())}px`
}
// Gives everything its place. While something is dragged, `keepScale` keeps the seconds as wide as they are.
function layTimeline(keepScale) {
  if (!movie || $('movie').hidden) return
  const { parts } = movie, total = lasting(parts), room = $('timeline').clientWidth - 2 * GAP
  if (room <= 0) return
  if (!keepScale) movie.scale = (room * zoom) / total
  $('timeInner').style.width = `${total * pixels()}px`
  let begin = 0
  parts.forEach((part, i) => {
    if ($('strip').children[i]) put($('strip').children[i], begin, (begin += lengthOf(part)))
  })
  // Things that are seen or heard at the same time get lines of their own.
  for (const box of [$('lanes'), $('songs')]) {
    const lanes = []
    for (const b of box.children) {
      const top = movie.tops.find((x) => x.id === Number(b.dataset.id)), [from, to] = timeOfTop(top, total)
      let n = lanes.findIndex((lane) => lane.every(([a, z]) => to <= a + 0.001 || from >= z - 0.001))
      if (n < 0) n = lanes.push([]) - 1
      lanes[n].push([from, to])
      put(b, from, to)
      b.style.top = `${n * 28}px`
    }
    box.style.height = `${lanes.length * 28}px`
  }
  $('dropMark').style.top = `${$('strip').offsetTop}px`
  drawRuler(total)
  $('zoomOutBtn').disabled = zoom <= 1
  $('zoomInBtn').disabled = pixels() >= 150
  layPlayhead()
}
function drawRuler(total) {
  const step = [0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 1200, 1800, 3600, 7200].find((s) => s * pixels() >= 70) ?? 14400
  const marks = []
  for (let at = 0; at <= total + 0.001; at += step) {
    const mark = Object.assign(document.createElement('span'), { textContent: step < 1 ? exactClock(at).slice(0, -1) : clock(at) })
    mark.style.left = `${at * pixels()}px`
    // The last one would stick out.
    if (at * pixels() < total * pixels() - 30 || !at) marks.push(mark)
  }
  $('ruler').replaceChildren(...marks)
}
function layPlayhead() {
  if (!movie?.scale) return
  const x = movie.at * pixels(), box = $('timeline')
  $('playhead').style.left = `${x}px`
  if (!dragging && zoom > 1 && (x < box.scrollLeft || x > box.scrollLeft + box.clientWidth - 2 * GAP)) box.scrollLeft = x - 60
}
new ResizeObserver(() => layTimeline()).observe($('timeline'))

function zoomBy(factor) {
  zoom = Math.max(1, zoom * factor)
  layTimeline()
  $('timeline').scrollLeft = movie.at * pixels() - $('timeline').clientWidth / 2
}
$('zoomInBtn').addEventListener('click', () => zoomBy(2))
$('zoomOutBtn').addEventListener('click', () => zoomBy(0.5))

// ---- Dragging ----

let dragging = false
// Calls `move` with how many seconds it was moved, and `end` when it is let go after moving.
function dragOn(e, holder, move, end) {
  const scroll = $('timeline').scrollLeft
  let moved = false
  dragging = true
  holder.setPointerCapture(e.pointerId)
  const go = (m) => {
    if (!movie || (!moved && Math.abs(m.clientX - e.clientX) < 4)) return
    moved = true
    move((m.clientX - e.clientX + $('timeline').scrollLeft - scroll) / pixels(), m)
  }
  const off = (m) => {
    holder.removeEventListener('pointermove', go)
    holder.removeEventListener('pointerup', off)
    holder.removeEventListener('pointercancel', off)
    dragging = false
    if (movie && moved) end(m.type === 'pointerup')
  }
  holder.addEventListener('pointermove', go)
  holder.addEventListener('pointerup', off)
  holder.addEventListener('pointercancel', off)
}
const hundredth = (n) => Math.round(n * 100) / 100

// Looking for a place: on the numbers, or beside what lies on top.
function scrub(e) {
  if (e.button || !movie || e.target.closest('.bar')) return
  stop()
  goTo(timeAt(e))
  dragOn(e, e.currentTarget, (_, m) => goTo(timeAt(m)), () => {})
}
$('ruler').addEventListener('pointerdown', scrub)
for (const id of ['lanes', 'songs']) $(id).addEventListener('pointerdown', scrub)

$('strip').addEventListener('pointerdown', (e) => {
  const el = e.target.closest('.part')
  if (e.button || !el) return
  stop()
  if (movie.top !== null) closeTop()
  const i = [...$('strip').children].indexOf(el), part = movie.parts[i], begin = beginOf(i), { edge } = e.target.dataset
  if (!edge) {
    goTo(Math.min(Math.max(timeAt(e), begin), begin + lengthOf(part) - 0.01))
    movePartByHand(e, el, i)
  } else {
    goTo(edge === 'start' ? begin : begin + lengthOf(part) - 0.02)
    cutPartByHand(e, el, i, edge)
  }
})

// A part goes between the two parts where it is let go.
function movePartByHand(e, el, i) {
  const { parts } = movie, others = parts.filter((_, k) => k !== i)
  let to = i
  dragOn(e, $('strip'), (seconds, m) => {
    el.classList.add('moving')
    el.style.translate = `${seconds * pixels()}px`
    const at = timeAt(m)
    let begin = 0
    to = 0
    parts.forEach((part, k) => {
      if (k !== i && at > begin + lengthOf(part) / 2) to++
      begin += lengthOf(part)
    })
    // The mark is where it will be, between the parts as they are now.
    const before = to <= i ? lasting(parts.slice(0, to)) : lasting(parts.slice(0, to + 1))
    $('dropMark').hidden = to === i
    $('dropMark').style.left = `${before * pixels()}px`
  }, (done) => {
    $('dropMark').hidden = true
    el.classList.remove('moving')
    el.style.translate = ''
    if (done && to !== i) moveTo(i, to, others)
  })
}

// Pulling on an edge makes a part shorter, or longer as far as its video goes.
function cutPartByHand(e, el, i, edge) {
  const { parts } = movie, part = parts[i], begin = beginOf(i), look = lookOf(part)
  // How much of its file there is before and after it, as it plays.
  const [less, more] = part.reverse ? [look.duration - part.end, part.start] : [part.start, isCounted(part) ? 3600 : look.duration - part.end]
  let { start, end } = part, head = 0
  dragOn(e, $('strip'), (seconds) => {
    const lasts = lengthOf(part)
    head = edge === 'start' ? hundredth(Math.min(Math.max(seconds, isCounted(part) ? 0 : -less), lasts - 0.1)) : 0
    const tail = edge === 'end' ? hundredth(Math.min(Math.max(seconds, 0.1 - lasts), more)) : 0
    start = part.start + (part.reverse ? -tail : head)
    end = part.end + (part.reverse ? -head : tail)
    put(el, begin + head, begin + lasts + tail)
    let after = begin + lasts + tail
    parts.slice(i + 1).forEach((next, k) => put($('strip').children[i + 1 + k], after, (after += lengthOf(next))))
    if (!isCounted(part)) $('partTimes').textContent = timesOf({ start, end })
    const now = { ...part, start, end }
    if (look.plays) screens[front].currentTime = seekTo(now, edge === 'start' ? 0 : end - start - 0.03)
  }, (done) => {
    if (!done || (start === part.start && end === part.end)) {
      layTimeline()
      return goTo(movie.at)
    }
    if (isCounted(part)) return setBlackLength(end - start)
    changeMovie(parts.map((p, k) => (k === i ? { ...p, start, end } : p)), edge === 'start' ? begin : begin + end - start - 0.05)
  })
}

// What lies on top and sounds can be moved and pulled freely. They hold on to the borders of parts and to the place shown.
for (const id of ['lanes', 'songs']) $(id).addEventListener('pointerdown', (e) => {
  const el = e.target.closest('.bar')
  if (e.button || !el) return
  stop()
  const top = movie.tops.find((x) => x.id === Number(el.dataset.id)), { edge } = e.target.dataset
  openTop(top)
  const total = lasting(movie.parts), [from, to] = timeOfTop(top, total), step = `${top.id} time`
  if (top.whole && !edge) return
  const places = [0, total, movie.at, ...movie.parts.map((_, i) => beginOf(i))]
  const near = (at) => places.find((p) => Math.abs(p - at) * pixels() < 7) ?? at
  dragOn(e, $(id), (seconds) => {
    let next
    if (!edge) {
      const begin = hundredth(Math.min(Math.max(near(from + seconds), 0), total - 0.1))
      next = { from: begin, to: begin + top.to - top.from }
    } else if (edge === 'end') {
      const most = isTimed(top) ? from + lookOfTop(top).duration - top.start : total
      next = { from, to: hundredth(Math.min(Math.max(near(to + seconds), from + 0.1), most, total)) }
    } else {
      const least = isTimed(top) ? Math.max(0, from - top.start) : 0
      const begin = hundredth(Math.min(Math.max(near(from + seconds), least), to - 0.1))
      next = { from: begin, to: top.whole ? total : top.to }
      if (isTimed(top)) next.start = top.start + begin - from
    }
    editTop({ ...next, whole: false }, step)
  }, stepDone)
})
