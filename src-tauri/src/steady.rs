//! Takes the shaking out of a video: finds how the camera moved from picture to picture, and moves
//! each picture to where it would be with a calm hand. The picture gets a little larger, so that
//! its moving edges are not seen.
use std::thread;

/// The pictures are compared at this width, which is fine enough and fast.
pub const SMALL: usize = 320;
/// How much larger the picture may get.
const MOST: f64 = 1.15;

/// How far everything moved: in widths of the picture, as an angle, and how much larger it got.
#[derive(Clone, Copy, Default, Debug)]
pub struct Move {
    x: f64,
    y: f64,
    turn: f64,
    zoom: f64,
}

impl Move {
    fn all(self) -> [f64; 4] {
        [self.x, self.y, self.turn, self.zoom]
    }
    fn of([x, y, turn, zoom]: [f64; 4]) -> Self {
        Self { x, y, turn, zoom }
    }
}

/// A grey picture in several sizes, each half of the one before.
pub struct Grey(Vec<(usize, usize, Vec<f32>)>);

impl Grey {
    pub fn new(w: usize, h: usize, dots: &[u8]) -> Self {
        // What is darker or brighter all over has not moved.
        let middle = dots.iter().map(|d| *d as f64).sum::<f64>() / dots.len().max(1) as f64;
        let mut all = vec![(w, h, soft(w, h, &dots.iter().map(|d| *d as f32 - middle as f32).collect::<Vec<_>>()))];
        while all.last().is_some_and(|(w, h, _)| w.min(h) / 2 >= 20) {
            let Some((w, h, big)) = all.last() else { break };
            let (nw, nh) = (w / 2, h / 2);
            let half = (0..nw * nh).map(|i| {
                let at = i / nw * 2 * w + i % nw * 2;
                (big[at] + big[at + 1] + big[at + w] + big[at + w + 1]) / 4.0
            });
            let half = half.collect();
            all.push((nw, nh, half));
        }
        Self(all)
    }
}

/// Each dot mixed with those around it, which takes out most of the noise.
fn soft(w: usize, h: usize, dots: &[f32]) -> Vec<f32> {
    let mut wide = dots.to_vec();
    for (row, from) in wide.chunks_exact_mut(w).zip(dots.chunks_exact(w)) {
        for x in 1..w - 1 {
            row[x] = (from[x - 1] + 2.0 * from[x] + from[x + 1]) / 4.0;
        }
    }
    let mut out = wide.clone();
    for i in w..w * (h - 1) {
        out[i] = (wide[i - w] + 2.0 * wide[i] + wide[i + w]) / 4.0;
    }
    out
}

/// How everything moved from picture `a` to picture `b`, or None when they do not show the same thing.
pub fn between(a: &Grey, b: &Grey) -> Option<Move> {
    let mut p = [0.0f64; 4];
    let mut off = (0.0, 0.0);
    // From the smallest size, where a large movement is only a few dots, to the largest.
    for (level, ((w, h, from), (_, _, to))) in a.0.iter().zip(&b.0).enumerate().rev() {
        let (w, h) = (*w, *h);
        let (mx, my) = ((w as f64 - 1.0) / 2.0, (h as f64 - 1.0) / 2.0);
        let wide = w as f64;
        // Turning and growing can only be told in the larger sizes.
        let free = if level + 1 == a.0.len() && level > 0 { 2 } else { 4 };
        let mut usual = f64::MAX;
        for _ in 0..12 {
            let (sin, cos) = p[2].sin_cos();
            let (c, s) = (cos * (1.0 + p[3]), sin * (1.0 + p[3]));
            let mut left = [[0.0f64; 4]; 4];
            let mut right = [0.0f64; 4];
            let (mut sum, mut count, mut size) = (0.0, 0.0, 0.0);
            for y in 1..h - 1 {
                let fy = y as f64 - my;
                for x in 1..w - 1 {
                    let fx = x as f64 - mx;
                    let bx = c * fx - s * fy + p[0] * wide + mx;
                    let by = s * fx + c * fy + p[1] * wide + my;
                    if !(bx >= 0.0 && by >= 0.0 && bx < wide - 1.0 && by < h as f64 - 1.0) {
                        continue;
                    }
                    let i = y * w + x;
                    let (ix, iy) = (bx as usize, by as usize);
                    let (rx, ry) = ((bx - ix as f64) as f32, (by - iy as f64) as f32);
                    let j = iy * w + ix;
                    let seen = (to[j] * (1.0 - rx) + to[j + 1] * rx) * (1.0 - ry) + (to[j + w] * (1.0 - rx) + to[j + w + 1] * rx) * ry;
                    let wrong = (seen - from[i]) as f64;
                    sum += wrong.abs();
                    size += from[i].abs() as f64;
                    count += 1.0;
                    // What moves by itself counts less, or not at all.
                    let far = wrong / (usual * 3.0);
                    if far.abs() >= 1.0 {
                        continue;
                    }
                    let weight = (1.0 - far * far).powi(2);
                    let gx = (from[i + 1] - from[i - 1]) as f64 / 2.0;
                    let gy = (from[i + w] - from[i - w]) as f64 / 2.0;
                    let j = [gx, gy, gy * fx - gx * fy, gx * fx + gy * fy];
                    for k in 0..free {
                        right[k] += weight * j[k] * wrong;
                        for l in 0..free {
                            left[k][l] += weight * j[k] * j[l];
                        }
                    }
                }
            }
            if count < (w * h) as f64 * 0.3 {
                return None;
            }
            off = (sum / count, size / count);
            usual = (sum / count).max(0.5);
            let step = solve(left, right, free)?;
            p[0] -= step[0] / wide;
            p[1] -= step[1] / wide;
            p[2] -= step[2];
            p[3] -= step[3];
            if step[0].abs() + step[1].abs() + (step[2].abs() + step[3].abs()) * wide / 2.0 < 0.01 {
                break;
            }
        }
    }
    // After a cut to another picture, hardly anything fits.
    let fits = off.0 < 2.0 || off.0 < off.1 * 0.6;
    (fits && p[0].abs() < 0.3 && p[1].abs() < 0.3 && p[2].abs() < 0.2 && p[3].abs() < 0.2).then(|| Move::of(p))
}

/// Solves `left` * x = `right` for the first `n` unknowns. None when the picture has nothing to hold on to.
fn solve(mut left: [[f64; 4]; 4], mut right: [f64; 4], n: usize) -> Option<[f64; 4]> {
    for i in 0..n {
        let before = left[i][i];
        for k in 0..i {
            let f = left[i][k] / left[k][k];
            for l in k..n {
                left[i][l] -= f * left[k][l];
            }
            right[i] -= f * right[k];
        }
        if !(left[i][i] > before * 1e-4 && left[i][i] > 1.0) {
            return None;
        }
    }
    let mut out = [0.0; 4];
    for i in (0..n).rev() {
        let known: f64 = (i + 1..n).map(|k| left[i][k] * out[k]).sum();
        out[i] = (right[i] - known) / left[i][i];
    }
    Some(out)
}

/// Where each picture has to go, and how much larger all of them get. `moves` are those from one
/// picture to the next, so there is one picture more. `shape` is the height compared to the width.
pub fn calm(moves: &[Option<Move>], fps: f64, shape: f64) -> (Vec<Move>, f64) {
    // Where the camera was at each picture, in pieces without a cut.
    let mut pieces = vec![vec![[0.0; 4]]];
    for m in moves {
        match m {
            Some(m) => {
                let piece = pieces.last_mut().unwrap();
                let last = piece[piece.len() - 1];
                piece.push(std::array::from_fn(|k| last[k] + m.all()[k]));
            }
            None => pieces.push(vec![[0.0; 4]]),
        }
    }
    let mut best = (vec![], 1.0);
    // The calmer, the more has to be cut off. The calmest that fits is taken.
    for seconds in [1.0, 0.7, 0.5, 0.35, 0.25, 0.15] {
        let out: Vec<Move> = pieces.iter().flat_map(|p| smooth(p, seconds * fps)).collect();
        let zoom = out.iter().map(|m| needs(m, shape)).fold(1.0, f64::max);
        best = (out, zoom);
        if zoom <= MOST {
            return best;
        }
    }
    // What still goes too far goes only as far as it can.
    for m in &mut best.0 {
        while needs(m, shape) > MOST {
            *m = Move::of(m.all().map(|n| n * 0.9));
        }
    }
    (best.0, MOST)
}

/// The way from where the camera was to the middle of where it was around that time.
fn smooth(path: &[[f64; 4]], width: f64) -> Vec<Move> {
    let last = path.len() as i64 - 1;
    // Before the start and after the end it goes on as it came, so that a slow turn stays one.
    let at = |i: i64, k: usize| {
        let turned = if i < 0 { (-i).min(last) } else if i > last { (2 * last - i).max(0) } else { return path[i as usize][k] };
        2.0 * path[if i < 0 { 0 } else { last as usize }][k] - path[turned as usize][k]
    };
    let far = (width * 2.5).ceil() as i64;
    let weights: Vec<f64> = (-far..=far).map(|d| (-0.5 * (d as f64 / width).powi(2)).exp()).collect();
    let all: f64 = weights.iter().sum();
    (0..=last).map(|i| Move::of(std::array::from_fn(|k| (-far..=far).zip(&weights).map(|(d, w)| w * at(i + d, k)).sum::<f64>() / all - at(i, k)))).collect()
}

/// How much larger a picture has to be so that no edge shows.
fn needs(m: &Move, shape: f64) -> f64 {
    let (sin, cos) = m.turn.sin_cos();
    let grown = 1.0 + m.zoom;
    let (x, y) = ((cos * m.x + sin * m.y) / grown, (cos * m.y - sin * m.x) / grown);
    let (half, high) = (0.5, shape / 2.0);
    let (ex, ey) = ((half * cos.abs() + high * sin.abs()) / grown, (half * sin.abs() + high * cos.abs()) / grown);
    let need = |reach: f64, room: f64| if room > 0.01 { reach / room } else { 100.0 };
    need(ex, half - x.abs()).max(need(ey, high - y.abs()))
}

/// Moves pictures, which are yuv420p and lie one after another in `all`. There is one of `to` for each.
pub fn apply(all: &mut [u8], w: usize, h: usize, to: &[Move], zoom: f64) {
    let size = w * h * 3 / 2;
    let hands = thread::available_parallelism().map_or(4, |n| n.get()).min(16);
    let share = to.len().div_ceil(hands).max(1);
    thread::scope(|s| {
        for (frames, to) in all.chunks_mut(size * share).zip(to.chunks(share)) {
            s.spawn(move || {
                let mut old = vec![0; size];
                for (frame, m) in frames.chunks_exact_mut(size).zip(to) {
                    old.copy_from_slice(frame);
                    let (light, colour) = frame.split_at_mut(w * h);
                    let (blue, red) = colour.split_at_mut(w * h / 4);
                    warp(&old[..w * h], light, w, h, m, zoom);
                    warp(&old[w * h..w * h * 5 / 4], blue, w / 2, h / 2, m, zoom);
                    warp(&old[w * h * 5 / 4..], red, w / 2, h / 2, m, zoom);
                }
            });
        }
    });
}

/// Weights of four dots in a row for a place between the middle two, in 1/64 steps.
fn curves() -> [[i32; 4]; 65] {
    std::array::from_fn(|i| {
        let t = i as f64 / 64.0;
        let w = [-0.5 * t + t * t - 0.5 * t * t * t, 1.0 - 2.5 * t * t + 1.5 * t * t * t, 0.5 * t + 2.0 * t * t - 1.5 * t * t * t, -0.5 * t * t + 0.5 * t * t * t];
        let mut w = w.map(|n| (n * 128.0).round() as i32);
        w[1] += 128 - w.iter().sum::<i32>();
        w
    })
}

fn warp(from: &[u8], to: &mut [u8], w: usize, h: usize, m: &Move, zoom: f64) {
    let curves = curves();
    let (sin, cos) = m.turn.sin_cos();
    let grown = 1.0 + m.zoom;
    let (c, s) = (cos / grown, sin / grown);
    let (mx, my) = ((w as f64 - 1.0) / 2.0, (h as f64 - 1.0) / 2.0);
    let (dx, dy) = (m.x * w as f64, m.y * w as f64);
    // 1/65536 of a dot.
    let fixed = |n: f64| (n * 65536.0).round() as i64;
    let (across, down) = (fixed(c / zoom), fixed(-s / zoom));
    let (right, bottom) = (w as i64 - 1, h as i64 - 1);
    for (y, row) in to.chunks_exact_mut(w).enumerate() {
        let (qx, qy) = (-mx / zoom - dx, (y as f64 - my) / zoom - dy);
        let (mut sx, mut sy) = (fixed(c * qx + s * qy + mx) + 512, fixed(c * qy - s * qx + my) + 512);
        for dot in row {
            let (ix, iy) = (sx >> 16, sy >> 16);
            let (cx, cy) = (&curves[(sx >> 10 & 63) as usize], &curves[(sy >> 10 & 63) as usize]);
            let mut sum = 0;
            if ix >= 1 && iy >= 1 && ix < right - 1 && iy < bottom - 1 {
                let mut at = (iy as usize - 1) * w + ix as usize - 1;
                for weight in cy {
                    let p = &from[at..at + 4];
                    sum += weight * (p[0] as i32 * cx[0] + p[1] as i32 * cx[1] + p[2] as i32 * cx[2] + p[3] as i32 * cx[3]);
                    at += w;
                }
            } else {
                for (j, weight) in cy.iter().enumerate() {
                    let line = (iy + j as i64 - 1).clamp(0, bottom) as usize * w;
                    for (i, part) in cx.iter().enumerate() {
                        sum += weight * part * from[line + (ix + i as i64 - 1).clamp(0, right) as usize] as i32;
                    }
                }
            }
            *dot = ((sum + 8192) >> 14).clamp(0, 255) as u8;
            sx += across;
            sy += down;
        }
    }
}
