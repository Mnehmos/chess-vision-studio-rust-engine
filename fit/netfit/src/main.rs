//! Trains the network in src/eval/net.rs from self-play records.
//!
//!   netfit OUT.net [--hidden 256] [--epochs 20] [--rate 0.001] [--mix 0.3] [--mix-end M]
//!          [--curve 160] [--batch 16384] [--seed 1] [--base 1] RECORDS.jsonl...
//!
//! The target for each quiet position mixes the chance of winning that the search score
//! implies with the game's result (`--mix` is the result's share, moving to `--mix-end` over
//! the run). With `--base 1` the net learns what to add to the handcrafted evaluation. Each
//! input weight is the sum of one shared by all king sets and one of its own, so rare king
//! positions still learn from common ones. One block of 2,000 lines in 50 is held out.
//! `--from OUT.net.raw` starts from an earlier net; with `--epochs 0` that only measures it.
//! `--decay D` shrinks each input weight's own part towards the shared ones.
//!
//!   netfit teach OUT.rows A.net,B.net RECORDS.jsonl...
//!
//! writes training rows that carry the mean answer of the nets given, for `--rows OUT.rows
//! --soft 0.7`: seven tenths of the target is then theirs. `--parts N` holds only one Nth of the
//! rows in memory at a time; give `teach` the files in random order then.
//!
//!   netfit check A.net RECORDS.jsonl...
//!
//! gives the held-out loss as the engine's own code computes it.
use cvs_bitboard_core::eval::net::{output, view, Net, Views, INPUTS, OUTPUTS, SCALE, SETS, STATES, UNIT, WEIGHT};
use cvs_bitboard_core::eval::terms::{reach, Evaluator};
use cvs_bitboard_core::attacks::is_square_attacked;
use cvs_bitboard_core::movegen::generate_legal_list;
use cvs_bitboard_core::see::see_ge;
use cvs_bitboard_core::Position;
use std::io::{BufRead, Write};

const THREADS: usize = 4;
/// The result's share in the held-out loss, the same for every run so that runs compare.
const TEST_MIX: f32 = 0.3;
const NO_TEACHER: i16 = i16::MAX;
/// Centipawns to chances of winning, unless `--curve` says otherwise.
const CURVE: f32 = 160.0;

/// One block of 2,000 lines in 50, so that whole games stay out of training.
fn held_out(line: usize) -> bool {
    line / 2000 % 50 == 7
}

fn position(line: &str) -> Option<Position> {
    let start = line.find("\"fen\":\"")? + 7;
    Position::from_fen(&line[start..start + line[start..].find('"')?]).ok()
}

/// Occupied squares, four bits a piece in square order, and the labels.
#[derive(Clone, Copy)]
#[repr(C)]
struct Row {
    all: u64,
    pieces: [u8; 16],
    /// Two bits a piece in square order: attacked by the other side, and defended by its own.
    states: u64,
    cp: i16,
    /// The handcrafted evaluation from the side to move, or 0 when the net replaces it.
    base: i16,
    /// What the teachers say, from the side to move, or `NO_TEACHER`.
    soft: i16,
    /// Twice White's result, or 3 when the position is not from a game.
    res: u8,
    stm: u8,
}

impl Row {
    /// The chance that the side to move wins: the search's view mixed with the game's result.
    fn target(&self, mix: f32, curve: f32) -> f32 {
        let sign = 1.0 - 2.0 * self.stm as f32;
        let won = 0.5 + sign * (self.res as f32 / 2.0 - 0.5);
        (1.0 - mix) * sigmoid(sign * self.cp as f32 / curve) + mix * won
    }
}

fn pack(line: &str, terms: &mut Evaluator, adds: bool) -> Option<Row> {
    let field = |name: &str| {
        let at = line.find(name)? + name.len();
        let rest = &line[at..];
        Some(&rest[..rest.find([',', '}'])?])
    };
    let cp: f32 = field("\"cp\":")?.parse().ok()?;
    if field("\"quiet\":")? != "true" || cp.abs() > 3000.0 {
        return None;
    }
    let res: f32 = field("\"res\":")?.parse().ok()?;
    let pos = position(line)?;
    let mut row = row_of(&pos, terms, adds);
    (row.cp, row.res) = (cp as i16, (res * 2.0) as u8);
    Some(row)
}

/// The inputs of a position, without labels.
fn row_of(pos: &Position, terms: &mut Evaluator, adds: bool) -> Row {
    let white = if adds { terms.white_for_net(pos) as i16 } else { 0 };
    let base = if pos.stm.index() == 0 { white } else { -white };
    let mut row = Row { all: pos.all, pieces: [0; 16], states: 0, cp: 0, base, soft: NO_TEACHER, res: 3, stm: pos.stm.index() as u8 };
    let reach = reach(pos);
    let (mut bb, mut i) = (pos.all, 0);
    while bb != 0 {
        let sq = bb.trailing_zeros();
        bb &= bb - 1;
        for c in 0..2 {
            for t in 0..6 {
                if pos.pieces[c][t] >> sq & 1 != 0 {
                    row.pieces[i / 2] |= ((c * 6 + t) as u8) << (4 * (i % 2));
                    row.states |= ((reach[c ^ 1] >> sq & 1) + 2 * (reach[c] >> sq & 1)) << (2 * i);
                }
            }
        }
        i += 1;
    }
    row
}

/// Active inputs of the side to move's view, then of the other, as rows of the merged table.
fn inputs(r: &Row, out: &mut [[u32; 32]; 2]) -> usize {
    let mut list = [(0usize, 0usize); 32];
    let (mut bb, mut n) = (r.all, 0);
    let mut kings = [0; 2];
    while bb != 0 {
        let sq = bb.trailing_zeros() as usize;
        bb &= bb - 1;
        let p = (r.pieces[n / 2] >> (4 * (n % 2)) & 15) as usize;
        if p % 6 == 5 {
            kings[p / 6] = sq;
        }
        list[n] = (p, sq);
        n += 1;
    }
    for v in 0..2 {
        let side = r.stm as usize ^ v;
        let flip = 56 * side;
        let (set, mirror) = view(kings[side] ^ flip);
        for i in 0..n {
            let (p, sq) = list[i];
            let plane = (p / 6 ^ side) * 6 + p % 6;
            let state = (r.states >> (2 * i) & 3) as usize;
            out[v][i] = (((set * STATES + state) * 12 + plane) * 64 + (sq ^ flip ^ mirror)) as u32;
        }
    }
    n
}

/// Inputs without the attacked and defended states.
const PLAIN: usize = INPUTS / STATES;

struct Shape {
    h: usize,
    /// The teachers' share in the target.
    soft: f32,
}
/// Offsets in the flat list of weights: merged or own input rows, shared rows, biases, output.
impl Shape {
    fn shared(&self) -> usize { SETS * INPUTS * self.h }
    fn bias(&self) -> usize { self.shared() + (INPUTS + SETS * PLAIN + PLAIN) * self.h }
    fn out(&self) -> usize { self.bias() + self.h }
    fn out_bias(&self) -> usize { self.out() + OUTPUTS * 2 * self.h }
    fn len(&self) -> usize { self.out_bias() + OUTPUTS }
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// Adds the gradient of the batch to `g` and returns the summed loss. `w` has merged rows.
fn learn(rows: &[Row], w: &[f32], g: Option<&mut [f32]>, s: &Shape, mix: f32, curve: f32) -> f64 {
    let h = s.h;
    let mut acc = [vec![0f32; h], vec![0f32; h]];
    let mut back = vec![0f32; h];
    let mut ix = [[0u32; 32]; 2];
    let mut total = 0f64;
    let mut g = g;
    for r in rows {
        let n = inputs(r, &mut ix);
        for v in 0..2 {
            acc[v].copy_from_slice(&w[s.bias()..s.bias() + h]);
            for &i in &ix[v][..n] {
                let row = &w[i as usize * h..][..h];
                acc[v].iter_mut().zip(row).for_each(|(a, x)| *a += x);
            }
        }
        let o = output(n as u32);
        let mut y = w[s.out_bias() + o] + r.base as f32 / SCALE as f32;
        for v in 0..2 {
            let ow = &w[s.out() + (o * 2 + v) * h..][..h];
            let mut lanes = [0f32; 16];
            for (a, x) in acc[v].chunks_exact(16).zip(ow.chunks_exact(16)) {
                for j in 0..16 {
                    let c = a[j].clamp(0.0, 1.0);
                    lanes[j] += c * c * x[j];
                }
            }
            y += lanes.iter().sum::<f32>();
        }
        let target = r.target(mix, curve);
        let soft = if r.res == 3 { 1.0 } else if r.soft == NO_TEACHER { 0.0 } else { s.soft };
        let target = if soft > 0.0 { (1.0 - soft) * target + soft * sigmoid(r.soft as f32 / curve) } else { target };
        let k = SCALE as f32 / curve;
        let p = sigmoid(y * k);
        let q = p.clamp(1e-6, 1.0 - 1e-6);
        total -= (target * q.ln() + (1.0 - target) * (1.0 - q).ln()) as f64;
        let Some(g) = g.as_deref_mut() else { continue };
        let d = (p - target) * k;
        g[s.out_bias() + o] += d;
        for v in 0..2 {
            let at = s.out() + (o * 2 + v) * h;
            let ow = &w[at..][..h];
            let og = &mut g[at..][..h];
            for j in 0..h {
                let a = acc[v][j];
                let c = a.clamp(0.0, 1.0);
                og[j] += d * c * c;
                back[j] = if a > 0.0 && a < 1.0 { 2.0 * d * c * ow[j] } else { 0.0 };
            }
            g[s.bias()..][..h].iter_mut().zip(&back).for_each(|(x, b)| *x += b);
            for &i in &ix[v][..n] {
                g[i as usize * h..][..h].iter_mut().zip(&back).for_each(|(x, b)| *x += b);
            }
        }
    }
    total
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
    }
}

/// Every input weight is a sum: its own, one shared by the king sets, one shared by the states,
/// and one shared by both. Calls `f` with (own, by set, by state, by both) for each block of rows.
fn blocks(h: usize) -> impl Iterator<Item = (usize, [usize; 3])> {
    let (one, plain) = (INPUTS * h, PLAIN * h);
    let start = SETS * one;
    (0..SETS * STATES).map(move |i| {
        let (set, state) = (i / STATES, i % STATES);
        (i * plain, [start + state * plain, start + one + set * plain, start + one + SETS * plain])
    })
}

/// The merged table: the sums of the parts, and everything else as it is.
fn merge(w: &[f32], out: &mut [f32], s: &Shape) {
    let size = PLAIN * s.h;
    out[s.bias()..].copy_from_slice(&w[s.bias()..]);
    let (own, _) = out.split_at_mut(s.shared());
    std::thread::scope(|t| {
        for ((at, parts), out) in blocks(s.h).zip(own.chunks_exact_mut(size)) {
            t.spawn(move || {
                out.copy_from_slice(&w[at..][..size]);
                for p in parts {
                    out.iter_mut().zip(&w[p..][..size]).for_each(|(o, x)| *o += x);
                }
            });
        }
    });
}

fn save(path: &str, w: &[f32], s: &Shape, adds: bool) {
    let mut m = vec![0f32; s.len()];
    merge(w, &mut m, s);
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    f.write_all(&(s.h as u32).to_le_bytes()).unwrap();
    f.write_all(&(adds as u32).to_le_bytes()).unwrap();
    let mut short = |x: f32, unit: i32| {
        let v = (x * unit as f32).round().clamp(-32768.0, 32767.0) as i16;
        f.write_all(&v.to_le_bytes()).unwrap();
    };
    m[..s.shared()].iter().for_each(|&x| short(x, UNIT));
    m[s.bias()..s.out()].iter().for_each(|&x| short(x, UNIT));
    m[s.out()..s.out_bias()].iter().for_each(|&x| short(x, WEIGHT));
    for &x in &m[s.out_bias()..] {
        f.write_all(&((x * (UNIT * WEIGHT) as f32).round() as i32).to_le_bytes()).unwrap();
    }
}

/// Mean loss of merged or unmerged weights; an unmerged table counts its own rows only.
fn loss(rows: &[Row], w: &[f32], s: &Shape, mix: f32, curve: f32) -> f64 {
    std::thread::scope(|t| {
        let hands: Vec<_> = rows
            .chunks(rows.len().div_ceil(THREADS).max(1))
            .map(|r| t.spawn(move || learn(r, w, None, s, mix, curve)))
            .collect();
        hands.into_iter().map(|h| h.join().unwrap()).sum::<f64>() / rows.len().max(1) as f64
    })
}

/// Writes every training row with the nets' mean answer and, for most, one more position: a quiet
/// move away from the game, which the nets alone label.
fn teach(out: &str, nets: &str, files: &[String]) {
    let nets: Vec<Net> = nets
        .split(',')
        .map(|f| Net::parse(&std::fs::read(f).expect(f)).expect("a net of this design"))
        .collect();
    let next = std::sync::Mutex::new(files.iter());
    let file = std::sync::Mutex::new(std::fs::File::create(out).unwrap());
    let work = || {
        let mut terms = Evaluator::default();
        let mut views: Vec<Views> = nets.iter().map(|n| Views::new(n, 1)).collect();
        let mut ask = |pos: &Position, base: i16, ply: usize| {
            let reach = reach(pos);
            let each = nets.iter().zip(&mut views);
            let sum: i32 = each.map(|(n, v)| v.evaluate(n, pos, reach, ply) + if n.adds { base as i32 } else { 0 }).sum();
            (sum / nets.len() as i32).clamp(-5000, 5000) as i16
        };
        loop {
            let Some(f) = next.lock().unwrap().next() else { return };
            let mut rng = Rng(f.bytes().fold(7, |a: u64, b| a.wrapping_mul(131) + b as u64));
            let mut rows: Vec<Row> = Vec::new();
            let r = std::io::BufReader::new(std::fs::File::open(f).expect(f));
            for (_, l) in r.lines().enumerate().filter(|(i, _)| !held_out(*i)) {
                let l = l.unwrap();
                let Some(mut row) = pack(&l, &mut terms, true) else { continue };
                let mut pos = position(&l).unwrap();
                row.soft = ask(&pos, row.base, 1);
                rows.push(row);
                let moves = generate_legal_list(&mut pos);
                let mut tries = (0..4).filter(|_| moves.len() > 0).map(|_| moves.get(rng.next() as usize % moves.len()));
                let Some(mv) = tries.find(|m| !m.flag.is_capture() && m.flag.promo_piece().is_none() && see_ge(&pos, *m, 0)) else {
                    continue;
                };
                pos.make(mv);
                if !is_square_attacked(&pos, pos.king_sq(pos.stm), pos.stm.flip(), pos.all) {
                    let mut near = row_of(&pos, &mut terms, true);
                    near.soft = ask(&pos, near.base, 0);
                    rows.push(near);
                }
            }
            // SAFETY: a `Row` has no padding, which its size shows, so all its bytes are set.
            let bytes = unsafe { std::slice::from_raw_parts(rows.as_ptr().cast::<u8>(), size_of_val(&rows[..])) };
            file.lock().unwrap().write_all(bytes).unwrap();
        }
    };
    std::thread::scope(|t| (0..THREADS).for_each(|_| { t.spawn(work); }));
}

/// Reads `n` rows of a file that `teach` wrote, from row `first` on.
fn load(mut f: &std::fs::File, first: u64, n: usize, rows: &mut Vec<Row>) {
    use std::io::{Read, Seek, SeekFrom};
    rows.clear();
    rows.reserve_exact(n);
    f.seek(SeekFrom::Start(first * size_of::<Row>() as u64)).unwrap();
    // SAFETY: the same program wrote the file, and every value of every field is valid.
    unsafe {
        f.read_exact(std::slice::from_raw_parts_mut(rows.as_mut_ptr().cast(), n * size_of::<Row>())).unwrap();
        rows.set_len(n);
    }
}

const _: () = assert!(size_of::<Row>() == 8 + 16 + 8 + 2 + 2 + 2 + 1 + 1);

/// The held-out loss of a net as the engine computes it, in whole numbers. It should match what
/// training printed; a difference means that the two programs disagree.
fn check(net: &str, files: &[String]) {
    let net = Net::parse(&std::fs::read(net).unwrap()).expect("a net of this design");
    let (mut terms, mut views) = (Evaluator::default(), Views::new(&net, 2));
    let (mut sum, mut results, mut n) = (0.0, 0.0, 0);
    for f in files {
        let r = std::io::BufReader::new(std::fs::File::open(f).expect(f));
        for (i, l) in r.lines().enumerate().filter(|(i, _)| held_out(*i)) {
            let l = l.unwrap();
            let Some(r) = pack(&l, &mut terms, net.adds) else { continue };
            let pos = position(&l).unwrap();
            let y = views.evaluate(&net, &pos, reach(&pos), i % 3) + r.base as i32;
            let log_loss = |mix: f32| {
                let q = sigmoid(y as f32 / CURVE).clamp(1e-6, 1.0 - 1e-6);
                let t = r.target(mix, CURVE);
                -(t * q.ln() + (1.0 - t) * (1.0 - q).ln()) as f64
            };
            sum += log_loss(TEST_MIX);
            results += log_loss(1.0);
            n += 1;
        }
    }
    println!("{n} held out: {:.5}, results only {:.5}", sum / n as f64, results / n as f64);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args[0] == "teach" {
        return teach(&args[1], &args[2], &args[3..]);
    }
    if args[0] == "check" {
        return check(&args[1], &args[2..]);
    }
    let (mut opts, mut files) = (std::collections::HashMap::new(), Vec::new());
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.strip_prefix("--") {
            Some(k) => { opts.insert(k.to_string(), it.next().expect("value")); }
            None => files.push(a),
        }
    }
    let get = |k: &str, d: f32| opts.get(k).map_or(d, |v| v.parse().expect(k));
    let out = files.remove(0);
    let s = Shape { h: get("hidden", 256.0) as usize, soft: get("soft", 0.0) };
    let epochs = get("epochs", 20.0);
    let rate = get("rate", 0.001);
    let mix = get("mix", 0.3);
    let mix_end = get("mix-end", mix);
    let curve = get("curve", CURVE);
    let adds = get("base", 0.0) > 0.0;
    let batch = get("batch", 16384.0) as usize;
    let mut rng = Rng(get("seed", 1.0) as u64);

    let only_held = opts.contains_key("rows");
    // Consecutive rows with one result belong together, so whole blocks of lines are held out.
    let next = std::sync::Mutex::new(files.iter());
    let parts: Vec<(Vec<Row>, Vec<Row>)> = std::thread::scope(|t| {
        let hands: Vec<_> = (0..THREADS).map(|_| t.spawn(|| {
            let (mut a, mut b) = (Vec::new(), Vec::new());
            let mut terms = Evaluator::default();
            loop {
                let Some(f) = next.lock().unwrap().next() else { return (a, b) };
                let r = std::io::BufReader::new(std::fs::File::open(f).expect(f));
                for (i, l) in r.lines().enumerate() {
                    if let Some(x) = pack(&l.unwrap(), &mut terms, adds) {
                        if held_out(i) { b.push(x) } else if !only_held { a.push(x) }
                    }
                }
            }
        })).collect();
        hands.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let (mut train, mut held) = (Vec::new(), Vec::new());
    for (a, b) in parts {
        train.extend(a);
        held.extend(b);
    }
    // Rows from `netfit teach` take the place of the records', which are still held out.
    let taught = opts.get("rows").map(|p| {
        assert!(adds, "--rows needs --base 1");
        std::fs::File::open(p).expect(p)
    });
    let parts = taught.as_ref().map_or(1, |_| get("parts", 1.0) as u64);
    let size = taught.as_ref().map_or(train.len(), |f| f.metadata().unwrap().len() as usize / size_of::<Row>());
    println!("{size} rows, {} held out", held.len());
    let many: Vec<Row> = held.iter().filter(|r| r.all.count_ones() >= 18).copied().collect();

    let n = s.len();
    let mut w = vec![0f32; n];
    if let Some(p) = opts.get("from") {
        let raw = std::fs::read(p).unwrap();
        w.iter_mut().zip(raw.chunks_exact(4)).for_each(|(x, b)| *x = f32::from_le_bytes(b.try_into().unwrap()));
    } else {
        // About 30 active inputs should leave a unit within its range at the start.
        for x in &mut w[s.shared()..s.bias()] { *x = rng.unit() * 0.06; }
        for x in &mut w[s.bias()..s.out()] { *x = 0.3; }
        for x in &mut w[s.out()..s.out_bias()] { *x = if adds { 0.0 } else { rng.unit() * 0.02 }; }
    }
    let mut merged = vec![0f32; n];
    merge(&w, &mut merged, &s);
    let (a, b) = (loss(&held, &merged, &s, TEST_MIX, curve), loss(&held, &merged, &s, 1.0, curve));
    println!("start: held out {a:.5}, results only {b:.5}, 18+ pieces {:.5} {:.5}", loss(&many, &merged, &s, TEST_MIX, curve), loss(&many, &merged, &s, 1.0, curve));
    let (mut m, mut v) = (vec![0f32; n], vec![0f32; n]);
    let mut grads: Vec<Vec<f32>> = (0..THREADS).map(|_| vec![0f32; n]).collect();
    let each = size / parts as usize;
    let steps = (each / batch * parts as usize) as f32 * epochs;
    let mut step = 0f32;
    let started = std::time::Instant::now();
    let limit = 127.0 / WEIGHT as f32;
    let (decay, shared) = (get("decay", 0.0), s.shared());
    for epoch in 0..epochs as usize {
        let mut sum = 0f64;
        let mut count = 0;
        for part in 0..parts {
            if let Some(f) = &taught {
                load(f, part * each as u64, each, &mut train);
            }
            for i in (1..train.len()).rev() {
                train.swap(i, (rng.next() % (i as u64 + 1)) as usize);
            }
            for b in train.chunks_exact(batch) {
                step += 1.0;
                let done = step / steps;
                let lr = rate * (0.01 + 0.99 * 0.5 * (1.0 + (std::f32::consts::PI * done).cos())) * (step / 200.0).min(1.0);
                let mix = mix + (mix_end - mix) * done;
                merge(&w, &mut merged, &s);
                sum += std::thread::scope(|t| {
                    let hands: Vec<_> = b.chunks(batch.div_ceil(THREADS)).zip(&mut grads).map(|(rows, g)| {
                        let (merged, s) = (&merged, &s);
                        t.spawn(move || {
                            g.fill(0.0);
                            learn(rows, merged, Some(g), s, mix, curve)
                        })
                    }).collect();
                    hands.into_iter().map(|h| h.join().unwrap()).sum::<f64>()
                });
                count += b.len();
                // Reduce, add up the shared rows, then Adam; all by blocks of units in parallel.
                let (c1, c2) = (1.0 - 0.9f32.powf(step), 1.0 - 0.999f32.powf(step));
                let scale = 1.0 / b.len() as f32;
                let size = n.div_ceil(THREADS);
                let mut total = vec![0f32; 0];
                std::mem::swap(&mut total, &mut merged);
                std::thread::scope(|t| {
                    for (k, part) in total.chunks_mut(size).enumerate() {
                        let grads = &grads;
                        t.spawn(move || {
                            let at = k * size;
                            part.copy_from_slice(&grads[0][at..at + part.len()]);
                            for g in &grads[1..] {
                                part.iter_mut().zip(&g[at..]).for_each(|(a, x)| *a += x);
                            }
                        });
                    }
                });
                {
                    let (own, rest) = total.split_at_mut(s.shared());
                    let (size, start) = (PLAIN * s.h, s.shared());
                    rest[..s.bias() - start].fill(0.0);
                    for (at, parts) in blocks(s.h) {
                        for p in parts {
                            rest[p - start..][..size].iter_mut().zip(&own[at..]).for_each(|(a, x)| *a += x);
                        }
                    }
                }
                std::thread::scope(|t| {
                    for (k, (((w, m), v), g)) in w.chunks_mut(size).zip(m.chunks_mut(size)).zip(v.chunks_mut(size)).zip(total.chunks(size)).enumerate() {
                        t.spawn(move || {
                            for i in 0..w.len() {
                                let g = g[i] * scale;
                                m[i] = 0.9 * m[i] + 0.1 * g;
                                v[i] = 0.999 * v[i] + 0.001 * g * g;
                                w[i] = (w[i] - lr * (m[i] / c1) / ((v[i] / c2).sqrt() + 1e-8)).clamp(-limit, limit);
                            }
                            let own = shared.saturating_sub(k * size).min(w.len());
                            w[..own].iter_mut().for_each(|x| *x *= 1.0 - lr * decay);
                        });
                    }
                });
                std::mem::swap(&mut total, &mut merged);
            }
        }
        merge(&w, &mut merged, &s);
        // Held out: loss against the training target, and against the results alone.
        let (a, r) = (loss(&held, &merged, &s, TEST_MIX, curve), loss(&held, &merged, &s, 1.0, curve));
        println!("epoch {:2}: train {:.5}, held out {:.5}, results only {:.5}, 18+ pieces {:.5} {:.5}, {:.0}s", epoch + 1, sum / count as f64, a, r, loss(&many, &merged, &s, TEST_MIX, curve), loss(&many, &merged, &s, 1.0, curve), started.elapsed().as_secs_f64());
        save(&out, &w, &s, adds);
    }
    let raw: Vec<u8> = w.iter().flat_map(|x| x.to_le_bytes()).collect();
    std::fs::write(format!("{out}.raw"), raw).unwrap();
}
