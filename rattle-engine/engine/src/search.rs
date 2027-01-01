//! Alpha-beta search with a transposition table.

use crate::board::*;
use crate::eval::evaluate;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

pub const MATE: i32 = 32000;
const WON: i32 = 31000;
const INFINITE: i32 = 32001;
const MAX_PLY: usize = 120;
const EXACT: u8 = 3;
const AT_LEAST: u8 = 1;
const AT_MOST: u8 = 2;
const VALUES: [i32; 7] = [100, 320, 330, 500, 950, 20000, 0];

#[derive(Clone, Copy)]
struct Entry {
    key: u32,
    best: Move,
    score: i16,
    eval: i16,
    depth: u8,
    /// The bound's kind, and the search's age times four.
    mark: u8,
}

const BLANK: Entry = Entry { key: 0, best: 0, score: 0, eval: 0, depth: 0, mark: 0 };

#[derive(Clone, Copy)]
pub struct Limits {
    pub depth: i32,
    pub nodes: u64,
    /// In milliseconds. No new iteration starts after `soft`, and the search stops at `hard`.
    pub soft: u64,
    pub hard: u64,
}

#[derive(Clone, Copy)]
struct Frame {
    eval: i32,
    /// 64 times the piece that moved, plus where to. 768 for a null move.
    moved: usize,
    killer: Move,
    excluded: Move,
}

pub struct Search {
    table: Vec<Entry>,
    age: u8,
    /// By side, from and to.
    history: Vec<i16>,
    /// By the previous move, and then this one.
    follow: Vec<i16>,
    captures: Vec<i16>,
    /// How wrong the evaluation has been, by pawn structure.
    corrections: Vec<i16>,
    frames: [Frame; 128],
    pub past: Vec<u64>,
    reductions: Vec<i32>,
    pub nodes: u64,
    limits: Limits,
    start: Instant,
    pub stop: Arc<AtomicBool>,
    stopped: bool,
    best: Move,
    pub quiet: bool,
}

const MOVED: usize = 769;

impl Search {
    pub fn new(megabytes: usize, stop: Arc<AtomicBool>) -> Search {
        let mut reductions = vec![0; 64 * 64];
        for depth in 1..64usize {
            for count in 1..64usize {
                let x = (depth as f64).ln() * (count as f64).ln();
                reductions[depth * 64 + count] = (0.8 + x / 2.2) as i32;
            }
        }
        let mut out = Search {
            table: Vec::new(),
            age: 0,
            history: vec![0; 2 * 4096],
            follow: vec![0; MOVED * 768],
            captures: vec![0; 768 * 7],
            corrections: vec![0; 2 * 16384],
            frames: [Frame { eval: 0, moved: 768, killer: 0, excluded: 0 }; 128],
            past: Vec::new(),
            reductions,
            nodes: 0,
            limits: Limits { depth: 100, nodes: u64::MAX, soft: u64::MAX, hard: u64::MAX },
            start: Instant::now(),
            stop,
            stopped: false,
            best: 0,
            quiet: false,
        };
        out.resize(megabytes);
        out
    }

    pub fn resize(&mut self, megabytes: usize) {
        self.table = Vec::new();
        self.table = vec![BLANK; megabytes.max(1) * 1024 * 1024 / 12];
    }

    pub fn clear(&mut self) {
        self.table.fill(BLANK);
        self.history.fill(0);
        self.follow.fill(0);
        self.captures.fill(0);
        self.corrections.fill(0);
    }

    fn slot(&self, key: u64) -> usize {
        ((key as u128 * self.table.len() as u128) >> 64) as usize
    }

    fn store(&mut self, key: u64, best: Move, score: i32, eval: i32, depth: i32, bound: u8, ply: usize) {
        let slot = self.slot(key);
        let old = self.table[slot];
        let same = old.key == key as u32;
        let depth = depth.max(0);
        if same && bound != EXACT && old.mark >> 2 == self.age && depth + 3 < old.depth as i32 {
            return;
        }
        let score = if score > WON { score + ply as i32 } else if score < -WON { score - ply as i32 } else { score };
        self.table[slot] = Entry {
            key: key as u32,
            best: if best == 0 && same { old.best } else { best },
            score: score as i16,
            eval: eval as i16,
            depth: depth as u8,
            mark: bound | self.age << 2,
        };
    }

    fn out_of_time(&mut self) -> bool {
        if self.stopped {
            return true;
        }
        if self.nodes >= self.limits.nodes {
            self.stopped = true;
        } else if self.nodes & 1023 == 0 {
            self.stopped = self.stop.load(Ordering::Relaxed) || self.elapsed() >= self.limits.hard;
        }
        self.stopped
    }

    pub fn elapsed(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn is_draw(&self, board: &Board) -> bool {
        if board.quiet_plies >= 100 {
            return true;
        }
        let heavy = board.pieces[PAWN] | board.pieces[ROOK] | board.pieces[QUEEN];
        if heavy == 0 && (board.pieces[KNIGHT] | board.pieces[BISHOP]).count_ones() <= 1 {
            return true;
        }
        let n = self.past.len();
        let reach = (board.quiet_plies as usize).min(n);
        let mut back = 2;
        while back <= reach {
            if self.past[n - back] == board.key {
                return true;
            }
            back += 2;
        }
        false
    }

    fn corrected(&self, board: &Board, raw: i32) -> i32 {
        let fix = self.corrections[board.side * 16384 + (board.pawn_key & 16383) as usize] as i32;
        (raw + fix / 128).clamp(-WON + 1, WON - 1)
    }

    /// Makes a move and notes it, or gives nothing if it isn't legal.
    fn play(&mut self, board: &Board, m: Move, ply: usize) -> Option<Board> {
        let mut next = *board;
        let moved = (board.at[from(m)] as usize % 12) * 64 + to(m);
        if !next.make(m) {
            return None;
        }
        self.frames[ply].moved = moved;
        self.past.push(board.key);
        self.nodes += 1;
        Some(next)
    }

    fn quiet_index(&self, board: &Board, m: Move) -> usize {
        board.side * 4096 + (m & 4095) as usize
    }

    fn quiet_score(&self, board: &Board, m: Move, ply: usize) -> i32 {
        let now = (board.at[from(m)] as usize % 12) * 64 + to(m);
        let mut total = self.history[self.quiet_index(board, m)] as i32;
        for back in 1..3 {
            if ply >= back {
                total += self.follow[self.frames[ply - back].moved * 768 + now] as i32;
            }
        }
        total
    }

    fn capture_index(&self, board: &Board, m: Move) -> usize {
        ((board.at[from(m)] as usize % 12) * 64 + to(m)) * 7 + board.piece_at(to(m))
    }

    fn learn(&mut self, board: &Board, m: Move, ply: usize, bonus: i32) {
        if is_noisy(m) {
            let i = self.capture_index(board, m);
            nudge(&mut self.captures[i], bonus);
            return;
        }
        let i = self.quiet_index(board, m);
        nudge(&mut self.history[i], bonus);
        let now = (board.at[from(m)] as usize % 12) * 64 + to(m);
        for back in 1..3 {
            if ply >= back {
                let i = self.frames[ply - back].moved * 768 + now;
                nudge(&mut self.follow[i], bonus);
            }
        }
    }

    fn quiesce(&mut self, board: &Board, mut alpha: i32, beta: i32, ply: usize) -> i32 {
        if self.out_of_time() {
            return 0;
        }
        if self.is_draw(board) {
            return 0;
        }
        let in_check = board.in_check();
        if ply >= MAX_PLY {
            return if in_check { 0 } else { evaluate(board) };
        }
        let entry = self.table[self.slot(board.key)];
        let found = entry.key == board.key as u32 && entry.mark & 3 != 0;
        if found {
            let score = unpack(entry.score, ply);
            let bound = entry.mark & 3;
            if bound == EXACT || (bound == AT_LEAST && score >= beta) || (bound == AT_MOST && score <= alpha) {
                return score;
            }
        }
        let raw = if in_check { 0 } else if found { entry.eval as i32 } else { evaluate(board) };
        let mut best = ply as i32 - MATE;
        let mut margin = -INFINITE;
        if !in_check {
            best = self.corrected(board, raw);
            if best >= beta {
                return best;
            }
            alpha = alpha.max(best);
            margin = best + 150;
        }
        let mut moves = Moves::new();
        board.generate(&mut moves, true);
        if in_check {
            board.generate(&mut moves, false);
        }
        let hint = if found { entry.best } else { 0 };
        let mut scores = [0i32; 256];
        for i in 0..moves.len {
            let m = moves.list[i];
            scores[i] = if m == hint {
                1 << 30
            } else if is_noisy(m) {
                gain(board, m) * 16 + self.captures[self.capture_index(board, m)] as i32 + (1 << 20)
            } else {
                self.quiet_score(board, m, ply)
            };
        }
        let mut top = 0;
        let mut bound = AT_MOST;
        for i in 0..moves.len {
            let m = pick(&mut moves, &mut scores, i);
            if best > -WON {
                if in_check {
                    if !is_noisy(m) {
                        break;
                    }
                } else if kind(m) < PROMOTE && margin + gain(board, m) <= alpha {
                    best = best.max(margin + gain(board, m));
                    continue;
                }
                if !wins(board, m, 0) {
                    continue;
                }
            }
            let Some(next) = self.play(board, m, ply) else { continue };
            let score = -self.quiesce(&next, -beta, -alpha, ply + 1);
            self.past.pop();
            if self.stopped {
                return 0;
            }
            if score > best {
                best = score;
                if score > alpha {
                    alpha = score;
                    top = m;
                    if score >= beta {
                        bound = AT_LEAST;
                        break;
                    }
                }
            }
        }
        self.store(board.key, top, best, raw, 0, bound, ply);
        best
    }

    fn search(&mut self, board: &Board, mut depth: i32, mut alpha: i32, mut beta: i32, ply: usize, cut: bool) -> i32 {
        let in_check = board.in_check();
        if in_check {
            depth = depth.max(0) + 1;
        }
        if depth <= 0 {
            return self.quiesce(board, alpha, beta, ply);
        }
        if self.out_of_time() {
            return 0;
        }
        let root = ply == 0;
        let wide = beta - alpha > 1;
        if !root {
            if self.is_draw(board) {
                return 0;
            }
            if ply >= MAX_PLY {
                return if in_check { 0 } else { evaluate(board) };
            }
            alpha = alpha.max(ply as i32 - MATE);
            beta = beta.min(MATE - ply as i32 - 1);
            if alpha >= beta {
                return alpha;
            }
        }
        let excluded = self.frames[ply].excluded;
        let entry = self.table[self.slot(board.key)];
        let found = entry.key == board.key as u32 && entry.mark & 3 != 0;
        let known = unpack(entry.score, ply);
        let bound = entry.mark & 3;
        if found && !wide && excluded == 0 && entry.depth as i32 >= depth {
            if bound == EXACT || (bound == AT_LEAST && known >= beta) || (bound == AT_MOST && known <= alpha) {
                return known;
            }
        }
        let hint = if found { entry.best } else { 0 };

        let raw = if in_check { 0 } else if found { entry.eval as i32 } else { evaluate(board) };
        let mut eval = if in_check { -INFINITE } else { self.corrected(board, raw) };
        self.frames[ply].eval = eval;
        let improving = !in_check && ply >= 2 && eval > self.frames[ply - 2].eval;
        if found && !in_check {
            let useful = if known > eval { AT_LEAST } else { AT_MOST };
            if bound & useful != 0 {
                eval = known;
            }
        }
        self.frames[ply + 1].killer = 0;
        self.frames[ply + 1].excluded = 0;

        if !wide && !in_check && excluded == 0 && beta > -WON {
            if depth <= 7 && eval < WON && eval - 80 * (depth - improving as i32) >= beta {
                return (eval + beta) / 2;
            }
            if depth <= 3 && eval + 250 * depth < alpha {
                let score = self.quiesce(board, alpha, alpha + 1, ply);
                if score <= alpha {
                    return score;
                }
            }
            if depth >= 3 && eval >= beta && self.frames[ply - 1].moved != 768 && board.has_pieces(board.side) {
                let mut next = *board;
                next.make_null();
                self.frames[ply].moved = 768;
                self.past.push(board.key);
                self.nodes += 1;
                let less = 3 + depth / 3 + ((eval - beta) / 200).min(3);
                let score = -self.search(&next, depth - less, -beta, -beta + 1, ply + 1, !cut);
                self.past.pop();
                if self.stopped {
                    return 0;
                }
                if score >= beta {
                    return if score > WON { beta } else { score };
                }
            }
        }
        if depth >= 4 && hint == 0 && (wide || cut) {
            depth -= 1;
        }

        let mut moves = Moves::new();
        board.generate(&mut moves, true);
        board.generate(&mut moves, false);
        let killer = self.frames[ply].killer;
        let mut scores = [0i32; 256];
        for i in 0..moves.len {
            let m = moves.list[i];
            scores[i] = if m == hint {
                1 << 30
            } else if is_noisy(m) {
                let base = gain(board, m) * 16 + self.captures[self.capture_index(board, m)] as i32;
                if wins(board, m, 0) { base + (1 << 24) } else { base - (1 << 24) }
            } else if m == killer {
                1 << 22
            } else {
                self.quiet_score(board, m, ply)
            };
        }

        let before = alpha;
        let mut best = -INFINITE;
        let mut top = 0;
        let mut count = 0usize;
        let mut tried = [0 as Move; 64];
        let mut tried_len = 0usize;
        for i in 0..moves.len {
            let m = pick(&mut moves, &mut scores, i);
            if m == excluded {
                continue;
            }
            let noisy = is_noisy(m);
            let history = if noisy { 0 } else { self.quiet_score(board, m, ply) };
            if !root && best > -WON {
                if !noisy && !in_check {
                    let most = (3 + depth * depth) / if improving { 1 } else { 2 };
                    if depth <= 8 && count as i32 >= most {
                        continue;
                    }
                    if depth <= 7 && self.frames[ply].eval + 120 + 90 * depth <= alpha {
                        continue;
                    }
                    if depth <= 4 && history < -4000 * depth {
                        continue;
                    }
                }
                if depth <= 7 && scores[i] < 1 << 22 && !wins(board, m, if noisy { -90 } else { -55 } * depth) {
                    continue;
                }
            }

            let mut more = 0;
            if !root && m == hint && excluded == 0 && depth >= 8 && ply < 2 * 50 {
                if bound & AT_LEAST != 0 && entry.depth as i32 >= depth - 3 && known.abs() < WON {
                    let target = known - 2 * depth;
                    self.frames[ply].excluded = m;
                    let score = self.search(board, (depth - 1) / 2, target - 1, target, ply, cut);
                    self.frames[ply].excluded = 0;
                    self.frames[ply].killer = killer;
                    if self.stopped {
                        return 0;
                    }
                    if score < target {
                        more = if !wide && score < target - 20 { 2 } else { 1 };
                    } else if target >= beta {
                        return target;
                    } else if known >= beta {
                        more = -1;
                    }
                }
            }

            let Some(next) = self.play(board, m, ply) else { continue };
            count += 1;
            let deeper = depth - 1 + more;
            let mut score = 0;
            let mut full = wide && count == 1;
            if !full {
                let mut less = 0;
                if depth >= 3 && count > 1 + root as usize && (!noisy || scores[i] < 0) {
                    less = self.reductions[depth.min(63) as usize * 64 + count.min(63)];
                    if noisy {
                        less /= 2;
                    } else {
                        less -= history / 8000;
                    }
                    less += cut as i32 + !improving as i32 - wide as i32 - (m == killer) as i32;
                    less = less.clamp(0, (deeper - 1).max(0));
                }
                score = -self.search(&next, deeper - less, -alpha - 1, -alpha, ply + 1, less > 0 || !cut);
                if less > 0 && score > alpha {
                    score = -self.search(&next, deeper, -alpha - 1, -alpha, ply + 1, !cut);
                }
                full = wide && score > alpha && (root || score < beta);
            }
            if full {
                score = -self.search(&next, deeper, -beta, -alpha, ply + 1, false);
            }
            self.past.pop();
            if self.stopped {
                return 0;
            }
            if score > best {
                best = score;
                if score > alpha {
                    alpha = score;
                    top = m;
                    if root {
                        self.best = m;
                    }
                    if score >= beta {
                        break;
                    }
                }
            }
            if tried_len < 64 {
                tried[tried_len] = m;
                tried_len += 1;
            }
        }
        if count == 0 {
            return if excluded != 0 { alpha } else if in_check { ply as i32 - MATE } else { 0 };
        }
        if best >= beta {
            let bonus = (170 * depth - 90).min(1700);
            self.learn(board, top, ply, bonus);
            for i in 0..tried_len {
                let m = tried[i];
                if m != top && (is_noisy(m) || !is_noisy(top)) {
                    self.learn(board, m, ply, -bonus);
                }
            }
            if !is_noisy(top) {
                self.frames[ply].killer = top;
            }
        }
        if excluded == 0 {
            let bound = if best >= beta { AT_LEAST } else if best > before { EXACT } else { AT_MOST };
            let told = self.frames[ply].eval;
            let wrong = bound == EXACT || (bound == AT_LEAST && best > told) || (bound == AT_MOST && best < told);
            if !in_check && !is_noisy(top) && wrong && best.abs() < WON {
                let i = board.side * 16384 + (board.pawn_key & 16383) as usize;
                let weight = (depth + 1).min(16);
                let now = self.corrections[i] as i32;
                let aim = (best - told).clamp(-100, 100) * 128;
                // `told` already has the correction in it.
                let new = (now + aim * weight / 256).clamp(-8192, 8192);
                self.corrections[i] = new as i16;
            }
            self.store(board.key, top, best, raw, depth, bound, ply);
        }
        best
    }

    /// The best line, as far as the table remembers it.
    fn line(&self, board: &Board, depth: i32) -> String {
        let mut out = String::new();
        let mut at = *board;
        let mut m = self.best;
        for _ in 0..depth.min(30) {
            let legal = at.legal_moves();
            let mut ok = false;
            for i in 0..legal.len {
                ok = ok || legal.list[i] == m;
            }
            if !ok {
                break;
            }
            out.push(' ');
            out.push_str(&show(m));
            at.make(m);
            let entry = self.table[self.slot(at.key)];
            m = if entry.key == at.key as u32 { entry.best } else { 0 };
        }
        out
    }

    /// The move to play, or 0 if there is none.
    pub fn run(&mut self, board: &Board, limits: Limits) -> (Move, i32) {
        self.start = Instant::now();
        self.limits = limits;
        self.nodes = 0;
        self.stopped = false;
        self.age = (self.age + 1) & 63;
        let legal = board.legal_moves();
        if legal.len == 0 {
            return (0, 0);
        }
        self.best = legal.list[0];
        for frame in self.frames.iter_mut() {
            *frame = Frame { eval: 0, moved: 768, killer: 0, excluded: 0 };
        }
        let mut score = 0;
        let mut steady = 0u64;
        for depth in 1..limits.depth.min(100) + 1 {
            let last = self.best;
            let mut width = 20;
            let (mut alpha, mut beta) = (-INFINITE, INFINITE);
            if depth >= 5 {
                alpha = (score - width).max(-INFINITE);
                beta = (score + width).min(INFINITE);
            }
            loop {
                let got = self.search(board, depth, alpha, beta, 0, false);
                if self.stopped {
                    break;
                }
                score = got;
                width *= 2;
                if got <= alpha {
                    alpha = (got - width).max(-INFINITE);
                } else if got >= beta {
                    beta = (got + width).min(INFINITE);
                } else {
                    break;
                }
            }
            if self.stopped {
                break;
            }
            steady = if self.best == last { (steady + 1).min(5) } else { 0 };
            let ms = self.elapsed();
            if !self.quiet {
                let shown = if score > WON {
                    format!("mate {}", (MATE - score + 1) / 2)
                } else if score < -WON {
                    format!("mate {}", -(MATE + score) / 2)
                } else {
                    format!("cp {}", score)
                };
                let speed = self.nodes * 1000 / ms.max(1);
                let pv = self.line(board, depth);
                println!("info depth {} score {} nodes {} nps {} time {} pv{}", depth, shown, self.nodes, speed, ms, pv);
            }
            if limits.soft != u64::MAX && ms * 10 >= limits.soft * (14 - steady * 2) {
                break;
            }
        }
        (self.best, score)
    }
}

fn unpack(score: i16, ply: usize) -> i32 {
    let score = score as i32;
    if score > WON { score - ply as i32 } else if score < -WON { score + ply as i32 } else { score }
}

fn nudge(value: &mut i16, bonus: i32) {
    let now = *value as i32;
    *value = (now + bonus - now * bonus.abs() / 16384) as i16;
}

fn gain(board: &Board, m: Move) -> i32 {
    let taken = if kind(m) == EN_PASSANT { 100 } else { VALUES[board.piece_at(to(m))] };
    if kind(m) >= PROMOTE { taken + VALUES[promoted(m)] - 100 } else { taken }
}

/// Moves the best of the rest to place `i`.
fn pick(moves: &mut Moves, scores: &mut [i32; 256], i: usize) -> Move {
    let mut best = i;
    for j in i + 1..moves.len {
        if scores[j] > scores[best] {
            best = j;
        }
    }
    moves.list.swap(i, best);
    scores.swap(i, best);
    moves.list[i]
}

/// Whether the exchange that a move starts gains at least `least`.
pub fn wins(board: &Board, m: Move, least: i32) -> bool {
    if kind(m) == CASTLE || kind(m) >= PROMOTE {
        return least <= 0;
    }
    let (src, dst) = (from(m), to(m));
    let mut balance = gain(board, m) - least;
    if balance < 0 {
        return false;
    }
    balance -= VALUES[board.piece_at(src)];
    if balance >= 0 {
        return true;
    }
    let p = &board.pieces;
    let diagonal = p[BISHOP] | p[QUEEN];
    let straight = p[ROOK] | p[QUEEN];
    let mut occupied = (board.occupied() ^ (1u64 << src)) | (1u64 << dst);
    if kind(m) == EN_PASSANT {
        occupied ^= 1u64 << (dst ^ 8);
    }
    let mut attackers = board.attackers(dst, occupied) & occupied;
    let mut side = board.side ^ 1;
    loop {
        let mine = attackers & board.sides[side];
        if mine == 0 {
            break;
        }
        let mut piece = PAWN;
        while piece < KING && mine & p[piece] == 0 {
            piece += 1;
        }
        side ^= 1;
        if piece == KING {
            if attackers & board.sides[side] != 0 {
                side ^= 1;
            }
            break;
        }
        let men = mine & p[piece];
        occupied ^= men & men.wrapping_neg();
        attackers |= crate::bits::bishop(dst, occupied) & diagonal | crate::bits::rook(dst, occupied) & straight;
        attackers &= occupied;
        balance = -balance - 1 - VALUES[piece];
        if balance >= 0 {
            break;
        }
    }
    side != board.side
}
