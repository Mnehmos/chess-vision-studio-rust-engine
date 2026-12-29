//! Solves for the evaluation weights in src/eval/terms.bin from self-play records.
//!
//!   evalfit OUT.bin [--mix 0.4] [--spread 25] [--shrink 4] RECORDS.jsonl[.gz unpacked]...
//!
//! Model: the chance of winning is a logistic curve of the evaluation. The target for each
//! quiet position mixes the chance the search score implies with the game's result. The
//! problem is convex, and Newton's method solves it: each step is the exact solution of one
//! weighted least-squares system. Weights are pulled towards zero, and material towards the
//! usual piece values, with the strength of `--shrink` against a typical size of `--spread`.
use cvs_bitboard_core::eval::{phase_units, terms, ValueWeights};
use cvs_bitboard_core::Position;
use std::sync::Mutex;
use terms::TERMS;

const DIM: usize = 2 * TERMS;
const THREADS: usize = 4;

struct Counts(Vec<i32>);
impl terms::Sink for Counts {
    fn add(&mut self, term: usize, count: i32) {
        self.0[term] += count;
    }
}

struct Row {
    /// (term, count) with every term once, in order.
    x: Vec<(u16, i16)>,
    mg: f32,
    eg: [f32; 2], // blend factor when Black or White is ahead in the endgame part
    cp: f32,
    res: f32,
    old: f32,
}

fn parse(line: &str) -> Option<Row> {
    let r: serde_json::Value = serde_json::from_str(line).ok()?;
    let cp = r["cp"].as_f64()? as f32;
    if !r["quiet"].as_bool()? || cp.abs() > 3000.0 {
        return None;
    }
    let mut pos = Position::from_fen(r["fen"].as_str()?).ok()?;
    let mut counts = Counts(vec![0; TERMS]);
    terms::trace(&pos, &mut counts);
    let mg = phase_units(&pos) as f32 / 24.0;
    let eg = [false, true].map(|w| (1.0 - mg) * terms::endgame_scale(&pos, w) as f32 / 64.0);
    let x = counts.0.iter().enumerate().filter(|(_, &n)| n != 0);
    Some(Row {
        x: x.map(|(i, &n)| (i as u16, n as i16)).collect(),
        mg,
        eg,
        cp,
        res: r["res"].as_f64()? as f32,
        old: cvs_bitboard_core::eval::evaluate_white(&mut pos, &ValueWeights::default(), None) as f32,
    })
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

/// (score, endgame blend factor used)
fn score(r: &Row, w: &[f64]) -> (f64, f64) {
    let (mut mg, mut eg) = (0.0, 0.0);
    for &(i, n) in &r.x {
        mg += w[i as usize] * n as f64;
        eg += w[i as usize + TERMS] * n as f64;
    }
    let e = r.eg[usize::from(eg > 0.0)] as f64;
    (mg * r.mg as f64 + eg * e, e)
}

/// Mean log loss of the results at the best curve scale, and that scale.
fn loss(pairs: &[(f64, f64)]) -> (f64, f64) {
    (12..80)
        .map(|k| {
            let k = k as f64 * 8.0;
            let sum: f64 = pairs
                .iter()
                .map(|&(s, y)| {
                    let p = sigmoid(s / k).clamp(1e-7, 1.0 - 1e-7);
                    -(y * p.ln() + (1.0 - y) * (1.0 - p).ln())
                })
                .sum();
            (sum / pairs.len() as f64, k)
        })
        .fold((9.0, 0.0), |a, b| if b.0 < a.0 { b } else { a })
}

/// Solve A x = b for symmetric positive definite A (lower triangle, row-major), in place.
fn cholesky(a: &mut [f64], b: &mut [f64], n: usize) {
    const B: usize = 64;
    for k in (0..n).step_by(B) {
        let end = (k + B).min(n);
        for j in k..end {
            let mut d = a[j * n + j];
            for t in k..j {
                d -= a[j * n + t] * a[j * n + t];
            }
            let d = d.sqrt();
            a[j * n + j] = d;
            for i in j + 1..end {
                let dot: f64 = (k..j).map(|t| a[i * n + t] * a[j * n + t]).sum();
                a[i * n + j] = (a[i * n + j] - dot) / d;
            }
        }
        let (top, rest) = a.split_at_mut(end * n);
        let top = &*top;
        if rest.is_empty() {
            break;
        }
        // Panel below the block, then the trailing update, by rows in parallel.
        let rows: Vec<&mut [f64]> = rest.chunks_mut(n).collect();
        let panel: Vec<Mutex<Vec<f64>>> = rows.iter().map(|_| Mutex::new(Vec::new())).collect();
        let mut lots: Vec<Vec<(usize, &mut [f64])>> = (0..THREADS).map(|_| Vec::new()).collect();
        for (i, r) in rows.into_iter().enumerate() {
            lots[i % THREADS].push((i, r));
        }
        std::thread::scope(|s| {
            for lot in lots.iter_mut() {
                let panel = &panel;
                s.spawn(move || {
                    for (i, r) in lot.iter_mut() {
                        for j in k..end {
                            let dot: f64 = (k..j).map(|t| r[t] * top[j * n + t]).sum();
                            r[j] = (r[j] - dot) / top[j * n + j];
                        }
                        *panel[*i].lock().unwrap() = r[k..end].to_vec();
                    }
                });
            }
        });
        let panel: Vec<Vec<f64>> = panel.into_iter().map(|m| m.into_inner().unwrap()).collect();
        std::thread::scope(|s| {
            for lot in lots.iter_mut() {
                let panel = &panel;
                s.spawn(move || {
                    for (i, r) in lot.iter_mut() {
                        for j in 0..=*i {
                            let dot: f64 = panel[*i].iter().zip(&panel[j]).map(|(x, y)| x * y).sum();
                            r[end + j] -= dot;
                        }
                    }
                });
            }
        });
    }
    for i in 0..n {
        let dot: f64 = (0..i).map(|t| a[i * n + t] * b[t]).sum();
        b[i] = (b[i] - dot) / a[i * n + i];
    }
    for i in (0..n).rev() {
        let dot: f64 = (i + 1..n).map(|t| a[t * n + i] * b[t]).sum();
        b[i] = (b[i] - dot) / a[i * n + i];
    }
}

fn main() {
    let (mut mix, mut spread, mut shrink) = (0.4, 25.0, 4.0);
    let mut files = Vec::new();
    let mut args = std::env::args().skip(1);
    let out = args.next().expect("output file");
    while let Some(a) = args.next() {
        let mut number = || args.next().and_then(|v| v.parse::<f64>().ok()).expect("a number");
        match a.as_str() {
            "--mix" => mix = number(),
            "--spread" => spread = number(),
            "--shrink" => shrink = number(),
            _ => files.push(a),
        }
    }
    let mut rows: Vec<Row> = Vec::new();
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        std::thread::scope(|s| {
            let parts: Vec<_> = lines
                .chunks(lines.len().div_ceil(THREADS).max(1))
                .map(|c| s.spawn(move || c.iter().filter_map(|l| parse(l)).collect::<Vec<_>>()))
                .collect();
            for p in parts {
                rows.extend(p.join().unwrap());
            }
        });
    }
    // Rows follow game order, so blocks of 2,000 keep the held-out games apart.
    let (mut train, mut held) = (Vec::new(), Vec::new());
    for (i, r) in rows.into_iter().enumerate() {
        if i / 2000 % 20 == 19 { held.push(r) } else { train.push(r) }
    }
    let of = |f: &dyn Fn(&Row) -> f64| held.iter().map(|r| (f(r), r.res as f64)).collect::<Vec<_>>();
    let (search_loss, k) = loss(&of(&|r| r.cp as f64));
    println!("{} rows, {} held out", train.len(), held.len());
    println!("held-out loss: search {search_loss:.5} at scale {k}, old evaluation {:?}", loss(&of(&|r| r.old as f64)));

    let mut prior = vec![0.0; DIM];
    for (i, v) in [100.0, 320.0, 330.0, 500.0, 950.0].into_iter().enumerate() {
        prior[i] = v;
        prior[i + TERMS] = v;
    }
    let pull = shrink / (spread * spread);
    let mut w = prior.clone();
    for step in 0..6 {
        let sums: Vec<(Vec<f64>, Vec<f64>)> = std::thread::scope(|s| {
            let parts: Vec<_> = train
                .chunks(train.len().div_ceil(THREADS))
                .map(|c| {
                    let w = &w;
                    s.spawn(move || {
                        let (mut a, mut g) = (vec![0.0; DIM * DIM], vec![0.0; DIM]);
                        for r in c {
                            let (v, e) = score(r, w);
                            let m = r.mg as f64;
                            let p = sigmoid(v / k);
                            let t = (1.0 - mix) * sigmoid(r.cp as f64 / k) + mix * r.res as f64;
                            let err = (p - t) / k;
                            // Bounded below so that a poor start cannot overshoot.
                            let h = (p * (1.0 - p)).max(0.02) / (k * k);
                            for (at, &(i, n)) in r.x.iter().enumerate() {
                                let (i, n) = (i as usize, n as f64);
                                g[i] += err * n * m;
                                g[i + TERMS] += err * n * e;
                                let (mm, me, ee) = (h * n * m * m, h * n * m * e, h * n * e * e);
                                let (top, bottom) = a.split_at_mut(TERMS * DIM);
                                let first = &mut top[i * DIM..][..TERMS];
                                let (second, third) = bottom[i * DIM..][..DIM].split_at_mut(TERMS);
                                for &(j, q) in &r.x[..=at] {
                                    let (j, q) = (j as usize, q as f64);
                                    first[j] += mm * q;
                                    second[j] += me * q;
                                    third[j] += ee * q;
                                }
                            }
                        }
                        (a, g)
                    })
                })
                .collect();
            parts.into_iter().map(|p| p.join().unwrap()).collect()
        });
        let mut it = sums.into_iter();
        let (mut a, mut g) = it.next().unwrap();
        for (b, h) in it {
            a.iter_mut().zip(b).for_each(|(x, y)| *x += y);
            g.iter_mut().zip(h).for_each(|(x, y)| *x += y);
        }
        // The middlegame-endgame block was filled for j <= i only; it is symmetric in i, j.
        for i in 0..TERMS {
            for j in 0..i {
                a[(j + TERMS) * DIM + i] = a[(i + TERMS) * DIM + j];
            }
        }
        for i in 0..DIM {
            let loose = if i % TERMS < 5 { 0.02 } else { 1.0 };
            a[i * DIM + i] += pull * loose;
            g[i] += pull * loose * (w[i] - prior[i]);
        }
        cholesky(&mut a, &mut g, DIM);
        w.iter_mut().zip(&g).for_each(|(x, d)| *x -= d);
        let change = (g.iter().map(|d| d * d).sum::<f64>() / DIM as f64).sqrt();
        println!("step {step}: change {change:.3}, held-out loss {:?}", loss(&of(&|r| score(r, &w).0)));
        if change < 0.05 {
            break;
        }
    }
    let mut bytes = Vec::new();
    for i in 0..TERMS {
        for v in [w[i], w[i + TERMS]] {
            bytes.extend(((v * 16.0).round().clamp(-32000.0, 32000.0) as i16).to_le_bytes());
        }
    }
    std::fs::write(&out, bytes).unwrap();
    println!("material {:?}", (0..5).map(|i| (w[i].round(), w[i + TERMS].round())).collect::<Vec<_>>());
    println!("wrote {out}");
}
