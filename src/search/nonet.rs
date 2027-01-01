//! The search used when no neural net is loaded.
//!
//! It is separate from the net's search because the two need opposite things: the
//! handcrafted evaluation is cheap, so this one relies on a selective tree, tables that
//! remember what worked across the whole game, and corrections to the evaluation learned
//! from its own results while it plays.
use super::{SearchIteration, SearchOptions, SearchResult, SearchResultSource, SearchTermination};
use super::{RootScope, Telemetry, MATE_SCORE};
use crate::eval::net::{Views, NET};
use crate::eval::terms::{self, Evaluator};
use crate::attacks::{
    bishop_attacks, is_square_attacked, king_attacks, knight_attacks, pawn_attacks, rook_attacks,
};
use crate::movegen::{
    generate_legal_list, generate_noisy_to, generate_quiet_to, is_pseudo_legal, MoveList,
    NodeInfo, MAX_MOVES,
};
use crate::see::{see_ge, SEE_VALUE};
use crate::{Color, Move, MoveFlag, Piece, Position};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Instant;

const MAX_PLY: usize = 120;
const INF: i32 = 32_000;
const MATE: i32 = 31_000;
/// Scores beyond this are mates.
const MATE_BOUND: i32 = MATE - 2 * MAX_PLY as i32;
/// Tablebase results sit between evaluations and mates.
const TB_WIN: i32 = MATE_BOUND - 1000;
const EVAL_LIMIT: i32 = 20_000;
/// Marks a node without a static evaluation (in check).
const NO_EVAL: i32 = -INF;

// ── transposition table ──────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
enum Bound {
    None = 0,
    Upper = 1,
    Lower = 2,
    Exact = 3,
}

#[derive(Clone, Copy)]
struct Hit {
    mv: Option<Move>,
    score: i32,
    eval: i32,
    depth: i32,
    bound: Bound,
    pv: bool,
}

const FLAGS: [MoveFlag; 14] = [
    MoveFlag::Quiet,
    MoveFlag::DoublePush,
    MoveFlag::KingCastle,
    MoveFlag::QueenCastle,
    MoveFlag::Capture,
    MoveFlag::EnPassant,
    MoveFlag::PromoN,
    MoveFlag::PromoB,
    MoveFlag::PromoR,
    MoveFlag::PromoQ,
    MoveFlag::PromoNCap,
    MoveFlag::PromoBCap,
    MoveFlag::PromoRCap,
    MoveFlag::PromoQCap,
];

/// 16 bits; 0 is no move, which would otherwise be a1 to a1.
fn pack(mv: Option<Move>) -> u16 {
    mv.map_or(0, |m| m.from as u16 | (m.to as u16) << 6 | (m.flag as u16) << 12)
}

fn unpack(bits: u16) -> Option<Move> {
    let flag = *FLAGS.get((bits >> 12) as usize)?;
    (bits != 0).then(|| Move::new((bits & 63) as u8, (bits >> 6 & 63) as u8, flag))
}

const CLUSTER: usize = 4;

/// Four 16-byte entries share a cache line. Each stores its key xored with its data, so an
/// entry torn between two threads fails the key test.
struct Table {
    words: Vec<u64>,
    offset: usize,
    clusters: u64,
}

impl Table {
    fn new(megabytes: usize) -> Table {
        let clusters = megabytes << 14;
        let words = vec![0u64; clusters * CLUSTER * 2 + 8];
        crate::huge::advise(words.as_ptr(), words.len());
        let offset = (64 - words.as_ptr() as usize % 64) % 64 / 8;
        Table { words, offset, clusters: clusters as u64 }
    }

    #[inline(always)]
    fn cluster(&self, key: u64) -> &[AtomicU64; CLUSTER * 2] {
        let i = ((key as u128 * self.clusters as u128) >> 64) as usize * CLUSTER * 2 + self.offset;
        debug_assert!(i + CLUSTER * 2 <= self.words.len());
        // SAFETY: `i` is in range by construction, and AtomicU64 has the layout of u64. The
        // words are only ever accessed through these atomics.
        unsafe { &*(self.words.as_ptr().add(i) as *const [AtomicU64; CLUSTER * 2]) }
    }

    #[inline(always)]
    fn prefetch(&self, key: u64) {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: a prefetch has no effect on memory contents.
        unsafe {
            use std::arch::x86_64::{_mm_prefetch, _MM_HINT_T0};
            _mm_prefetch(self.cluster(key).as_ptr() as *const i8, _MM_HINT_T0);
        }
    }

    // Data layout: move 16, score 16, eval 16, depth 8, bound 2, pv 1, generation 5.
    fn probe(&self, key: u64, ply: usize) -> Option<Hit> {
        for slot in self.cluster(key).chunks_exact(2) {
            let data = slot[1].load(Relaxed);
            if data != 0 && slot[0].load(Relaxed) ^ data == key {
                let mut score = (data >> 16) as i16 as i32;
                if score >= TB_WIN - 1000 {
                    score -= ply as i32;
                } else if score <= 1000 - TB_WIN {
                    score += ply as i32;
                }
                return Some(Hit {
                    mv: unpack(data as u16),
                    score,
                    eval: (data >> 32) as i16 as i32,
                    depth: (data >> 48) as u8 as i32,
                    bound: [Bound::None, Bound::Upper, Bound::Lower, Bound::Exact]
                        [(data >> 56 & 3) as usize],
                    pv: data >> 58 & 1 != 0,
                });
            }
        }
        None
    }

    fn store(&self, key: u64, generation: u8, ply: usize, new: Hit) {
        let slots = self.cluster(key);
        let (mut at, mut worst) = (0, i32::MAX);
        let mut mv = pack(new.mv);
        for i in 0..CLUSTER {
            let data = slots[i * 2 + 1].load(Relaxed);
            if data == 0 {
                at = i;
                worst = i32::MIN;
                continue;
            }
            let age = generation.wrapping_sub((data >> 59) as u8) & 31;
            let depth = (data >> 48) as u8 as i32;
            if slots[i * 2].load(Relaxed) ^ data == key {
                // Another thread got here first and knows more than a bare evaluation.
                if new.bound == Bound::None {
                    return;
                }
                if new.bound != Bound::Exact && age == 0 && new.depth + 4 < depth {
                    return;
                }
                if mv == 0 {
                    mv = data as u16;
                }
                at = i;
                break;
            }
            let worth = depth - 4 * age as i32;
            if worth < worst {
                worst = worth;
                at = i;
            }
        }
        let mut score = new.score;
        if score >= TB_WIN - 1000 {
            score += ply as i32;
        } else if score <= 1000 - TB_WIN {
            score -= ply as i32;
        }
        let data = mv as u64
            | (score as i16 as u16 as u64) << 16
            | (new.eval as i16 as u16 as u64) << 32
            | (new.depth.clamp(0, 255) as u64) << 48
            | (new.bound as u64) << 56
            | (new.pv as u64) << 58
            | ((generation & 31) as u64) << 59;
        slots[at * 2 + 1].store(data, Relaxed);
        slots[at * 2].store(key ^ data, Relaxed);
    }
}

// ── learned-while-playing tables ─────────────────────────────────────────────

const HISTORY_MAX: i32 = 16_384;

#[inline(always)]
fn learn(entry: &mut i16, bonus: i32) {
    let e = *entry as i32;
    *entry = (e + bonus - e * bonus.abs() / HISTORY_MAX) as i16;
}

fn table(len: usize) -> Box<[i16]> {
    vec![0i16; len].into_boxed_slice()
}

const PAWN_SLOTS: usize = 1024;
const CORRECTION_SLOTS: usize = 16_384;
/// Correction entries are in 1/256 centipawn-like units, limited to about 100 centipawns.
const CORRECTION_MAX: i32 = 16_384;

struct Tables {
    /// [side][from attacked][to attacked][from][to]
    quiet: Box<[i16]>,
    /// [side][piece][to][victim]
    capture: Box<[i16]>,
    /// [colored piece and square of an earlier move][piece][to]
    follow: Box<[i16]>,
    /// [pawn structure][side][piece][to]
    pawn: Box<[i16]>,
    /// [side][key kind][slot]
    correction: Box<[i16]>,
}

impl Tables {
    fn new() -> Tables {
        Tables {
            quiet: table(2 * 4 * 4096),
            capture: table(2 * 6 * 64 * 6),
            follow: table(768 * 384),
            pawn: table(PAWN_SLOTS * 768),
            correction: table(2 * 5 * CORRECTION_SLOTS),
        }
    }
}

// ── move ordering ────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Stage {
    Table,
    GenerateNoisy,
    GoodNoisy,
    GenerateQuiet,
    Quiet,
    BadNoisy,
    Done,
}

struct Picker {
    stage: Stage,
    table_move: Option<Move>,
    list: MoveList,
    scores: [i32; MAX_MOVES],
    next: usize,
    bad: MoveList,
    next_bad: usize,
    /// Captures must win at least this much in exchanges to be tried early.
    threshold: i32,
    skip_quiets: bool,
}

/// What ordering and pruning need to know about the node, beyond the position.
#[derive(Clone, Copy)]
struct QuietContext {
    ply: usize,
    side: usize,
    /// Squares the opponent attacks.
    threats: u64,
    /// Squares attacked by a less valuable enemy piece, per own piece.
    lesser: [u64; 6],
    pawn_slot: usize,
}

impl Picker {
    fn new(table_move: Option<Move>, threshold: i32) -> Picker {
        Picker {
            stage: if table_move.is_some() { Stage::Table } else { Stage::GenerateNoisy },
            table_move,
            list: MoveList::new(),
            scores: [0; MAX_MOVES],
            next: 0,
            bad: MoveList::new(),
            next_bad: 0,
            threshold,
            skip_quiets: false,
        }
    }

    /// Take the best-scored move that is left.
    #[inline]
    fn select(&mut self) -> Option<(Move, i32)> {
        let (at, len) = (self.next, self.list.len());
        if at >= len {
            return None;
        }
        // The first of the best, in two passes that the compiler turns into wide instructions.
        let left = &self.scores[at..len];
        let top = left.iter().fold(i32::MIN, |a, &s| a.max(s));
        let best = at + left.iter().position(|&s| s == top).unwrap_or(0);
        self.list.as_mut_slice().swap(at, best);
        self.scores.swap(at, best);
        self.next += 1;
        Some((self.list.get(at), self.scores[at]))
    }
}

// ── search state ─────────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
struct Frame {
    /// Corrected static evaluation, or `NO_EVAL` in check.
    eval: i32,
    mv: Option<Move>,
    /// Index of the move played here in `Tables::follow`.
    follow: usize,
    excluded: Option<Move>,
    killer: Option<Move>,
    /// Cutoffs among this node's children.
    cutoffs: u32,
    double_extensions: u32,
    /// Reduction the parent applied, in plies.
    reduction: i32,
    /// Slot in `Tables::quiet` of the move played here, if it was quiet.
    quiet_slot: Option<usize>,
}

const EMPTY_FRAME: Frame = Frame {
    eval: NO_EVAL,
    mv: None,
    follow: usize::MAX,
    excluded: None,
    killer: None,
    cutoffs: 0,
    double_extensions: 0,
    reduction: 0,
    quiet_slot: None,
};

/// Frames before the root, so that a node can look back without a bounds check.
const BEFORE: usize = 6;

pub(super) struct NoNet {
    table: Arc<Table>,
    generation: u8,
    tables: Box<Tables>,
    /// 1024 * ln(i)
    logs: [i32; 64],
    frames: Vec<Frame>,
    pv: Vec<Vec<Move>>,
    root_nodes: Vec<(Move, u64)>,
    root_scope: RootScope,
    tb: Option<Arc<crate::syzygy::Syzygy>>,
    evaluator: Evaluator,
    /// Running sums of the small net, when it is in use.
    views: Option<Views>,
    tel: Telemetry,
    max_nodes: u64,
    deadline: Option<Instant>,
    stop: Option<Arc<AtomicBool>>,
    aborted: Option<SearchTermination>,
    null_floor: usize,
    /// Score of the previous search, from the side to move, which is the same side in a game.
    last_score: Option<i32>,
    /// Extra threads' searches, which share the transposition table and nothing else.
    helpers: Vec<NoNet>,
}

#[inline(always)]
fn is_quiet(mv: Move) -> bool {
    !mv.flag.is_capture() && mv.flag.promo_piece().is_none()
}

#[inline(always)]
fn mover(pos: &Position, mv: Move) -> usize {
    pos.piece_at(mv.from).map_or(0, |(_, p)| p.index())
}

#[inline(always)]
fn victim(pos: &Position, mv: Move) -> usize {
    pos.piece_at(mv.to).map_or(0, |(_, p)| p.index())
}

fn has_pieces(pos: &Position) -> bool {
    let c = pos.stm.index();
    pos.occ[c] != pos.pieces[c][0] | pos.pieces[c][5]
}

fn bits(mut bb: u64) -> impl Iterator<Item = u8> {
    std::iter::from_fn(move || {
        (bb != 0).then(|| {
            let sq = bb.trailing_zeros() as u8;
            bb &= bb - 1;
            sq
        })
    })
}

impl NoNet {
    pub(super) fn new() -> NoNet {
        NoNet::with_table(64)
    }

    fn with_table(megabytes: usize) -> NoNet {
        let mut logs = [0; 64];
        for (i, l) in logs.iter_mut().enumerate().skip(1) {
            *l = ((i as f64).ln() * 1024.0) as i32;
        }
        NoNet {
            table: Arc::new(Table::new(megabytes)),
            generation: 0,
            tables: Box::new(Tables::new()),
            logs,
            frames: vec![EMPTY_FRAME; MAX_PLY + BEFORE + 4],
            pv: vec![Vec::with_capacity(MAX_PLY); MAX_PLY + 2],
            root_nodes: Vec::new(),
            root_scope: RootScope::All,
            tb: None,
            evaluator: Evaluator::default(),
            views: None,
            tel: Telemetry::default(),
            max_nodes: u64::MAX,
            deadline: None,
            stop: None,
            aborted: None,
            null_floor: 0,
            last_score: None,
            helpers: Vec::new(),
        }
    }

    pub(super) fn set_limits(
        &mut self,
        scope: RootScope,
        tb: Option<Arc<crate::syzygy::Syzygy>>,
        stop: Option<Arc<AtomicBool>>,
    ) {
        self.root_scope = scope;
        self.tb = tb;
        self.stop = stop;
    }

    #[inline(always)]
    fn at(&mut self, ply: usize) -> &mut Frame {
        &mut self.frames[ply + BEFORE]
    }

    /// Log-shaped base reduction in 1/1024 ply.
    #[inline(always)]
    fn reduction(&self, depth: i32, count: i32, quiet: bool) -> i32 {
        let l = &self.logs;
        let x = l[depth.min(63) as usize] * l[count.min(63) as usize] / 1024;
        if quiet {
            1150 + x * 1024 / 2000
        } else {
            200 + x * 1024 / 3300
        }
    }

    fn out_of_time(&mut self) -> bool {
        if self.aborted.is_some() {
            return true;
        }
        if self.tel.nodes >= self.max_nodes {
            self.aborted = Some(SearchTermination::NodeLimit);
        } else if self.tel.nodes & 1023 == 0 {
            if self.stop.as_ref().is_some_and(|s| s.load(Relaxed)) {
                self.aborted = Some(SearchTermination::ExternalStop);
            } else if self.deadline.is_some_and(|d| Instant::now() >= d) {
                self.aborted = Some(SearchTermination::HardTime);
            }
        }
        self.aborted.is_some()
    }

    // ── evaluation ───────────────────────────────────────────────────────────

    fn evaluate(&mut self, pos: &Position, ply: usize) -> i32 {
        let own = |white: i32| if pos.stm == Color::White { white } else { -white };
        let v = match &mut self.views {
            None => own(self.evaluator.white(pos)),
            Some(views) if NET.adds => {
                let v = own(self.evaluator.white_for_net(pos));
                v + views.evaluate(&NET, pos, self.evaluator.reach, ply)
            }
            Some(views) => views.evaluate(&NET, pos, terms::reach(pos), ply),
        };
        // Advantages count for more while there is material left to win with.
        let men = |t: usize| (pos.pieces[0][t] | pos.pieces[1][t]).count_ones() as i32;
        let material = men(0) + 3 * (men(1) + men(2)) + 5 * men(3) + 9 * men(4);
        (v * (1024 + 4 * (material - 45)) / 1024).clamp(-EVAL_LIMIT, EVAL_LIMIT)
    }

    fn correction_slots(&self, pos: &Position, ply: usize) -> [usize; 5] {
        let side = pos.stm.index() * 5 * CORRECTION_SLOTS;
        let slot = |k: u64| (k >> 40) as usize & (CORRECTION_SLOTS - 1);
        let previous = self.frames[ply + BEFORE - 1].follow;
        let last = if previous == usize::MAX { 0 } else { previous + 1 };
        let own = self.frames[ply + BEFORE - 2].follow;
        let pair = if previous == usize::MAX || own == usize::MAX { 0 } else { own * 769 + previous };
        [
            side + slot(pos.pawn_key),
            side + CORRECTION_SLOTS + slot(pos.piece_key[0]),
            side + 2 * CORRECTION_SLOTS + slot(pos.piece_key[1]),
            side + 3 * CORRECTION_SLOTS + last,
            side + 4 * CORRECTION_SLOTS + slot((pair as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
        ]
    }

    /// How far searches from similar positions have ended from their static evaluation.
    fn correction(&self, pos: &Position, ply: usize) -> i32 {
        let [a, b, c, d, e] = self.correction_slots(pos, ply);
        let t = &self.tables.correction;
        (t[a] as i32 * 2 + t[b] as i32 + t[c] as i32 + t[d] as i32 + t[e] as i32) / 350
    }

    fn learn_correction(&mut self, pos: &Position, ply: usize, depth: i32, error: i32) {
        let bonus = (error * depth * 2).clamp(-CORRECTION_MAX / 4, CORRECTION_MAX / 4);
        for slot in self.correction_slots(pos, ply) {
            learn(&mut self.tables.correction[slot], bonus);
        }
    }

    // ── history ──────────────────────────────────────────────────────────────

    fn context(&self, pos: &Position, ply: usize) -> QuietContext {
        let them = pos.stm.flip();
        let [p, n, b, r, q, k] = pos.pieces[them.index()];
        let pawn = if them == Color::White {
            (p & !0x0101_0101_0101_0101) << 7 | (p & !0x8080_8080_8080_8080) << 9
        } else {
            (p & !0x0101_0101_0101_0101) >> 9 | (p & !0x8080_8080_8080_8080) >> 7
        };
        let minor = bits(n).fold(0, |a, s| a | knight_attacks(s))
            | bits(b).fold(0, |a, s| a | bishop_attacks(s, pos.all));
        let rook = bits(r).fold(0, |a, s| a | rook_attacks(s, pos.all));
        let queen = bits(q)
            .fold(0, |a, s| a | bishop_attacks(s, pos.all) | rook_attacks(s, pos.all));
        QuietContext {
            ply,
            side: pos.stm.index(),
            threats: pawn | minor | rook | queen | king_attacks(k.trailing_zeros() as u8),
            lesser: [0, pawn, pawn, pawn | minor, pawn | minor | rook, 0],
            pawn_slot: (pos.pawn_key >> 40) as usize & (PAWN_SLOTS - 1),
        }
    }

    #[inline(always)]
    fn quiet_slot(cx: &QuietContext, mv: Move) -> usize {
        let hit = |sq: u8| (cx.threats >> (sq & 63) & 1) as usize;
        ((cx.side * 2 + hit(mv.from)) * 2 + hit(mv.to)) * 4096
            + mv.from as usize * 64
            + mv.to as usize
    }

    #[inline(always)]
    fn follow_base(&self, ply: usize, back: usize) -> Option<usize> {
        let f = self.frames[ply + BEFORE - back].follow;
        (f != usize::MAX).then_some(f * 384)
    }

    #[inline]
    fn quiet_history(&self, cx: &QuietContext, piece: usize, mv: Move) -> i32 {
        let t = &self.tables;
        let to = piece * 64 + mv.to as usize;
        let mut h = t.quiet[Self::quiet_slot(cx, mv)] as i32
            + t.pawn[(cx.pawn_slot * 2 + cx.side) * 384 + to] as i32 / 2;
        for back in [1, 2, 4] {
            if let Some(base) = self.follow_base(cx.ply, back) {
                h += t.follow[base + to] as i32 / if back == 4 { 2 } else { 1 };
            }
        }
        h
    }

    fn learn_quiet(&mut self, cx: &QuietContext, piece: usize, mv: Move, bonus: i32) {
        let to = piece * 64 + mv.to as usize;
        learn(&mut self.tables.quiet[Self::quiet_slot(cx, mv)], bonus);
        learn(&mut self.tables.pawn[(cx.pawn_slot * 2 + cx.side) * 384 + to], bonus);
        for back in [1, 2, 4] {
            if let Some(base) = self.follow_base(cx.ply, back) {
                learn(&mut self.tables.follow[base + to], bonus);
            }
        }
    }

    #[inline(always)]
    fn capture_slot(pos: &Position, mv: Move) -> usize {
        ((pos.stm.index() * 6 + mover(pos, mv)) * 64 + mv.to as usize) * 6 + victim(pos, mv)
    }

    fn learn_from_cutoff(
        &mut self,
        pos: &Position,
        cx: &QuietContext,
        best: Move,
        depth: i32,
        quiets: &MoveList,
        captures: &MoveList,
    ) {
        let bonus = (160 * depth - 80).min(1800);
        let malus = (200 * depth - 60).min(1600);
        if is_quiet(best) {
            self.at(cx.ply).killer = Some(best);
            // A cutoff at a shallow node by the only move tried says little.
            if depth > 3 || quiets.len() > 1 {
                self.learn_quiet(cx, mover(pos, best), best, bonus);
            }
            for &q in quiets.as_slice() {
                if q != best {
                    self.learn_quiet(cx, mover(pos, q), q, -malus);
                }
            }
        } else {
            learn(&mut self.tables.capture[Self::capture_slot(pos, best)], bonus);
        }
        for &c in captures.as_slice() {
            if c != best {
                learn(&mut self.tables.capture[Self::capture_slot(pos, c)], -malus);
            }
        }
    }

    // ── move ordering ────────────────────────────────────────────────────────

    fn score_noisy(&self, pos: &Position, p: &mut Picker) {
        for i in 0..p.list.len() {
            let mv = p.list.get(i);
            let promo = mv.flag.promo_piece();
            let mut s = self.tables.capture[Self::capture_slot(pos, mv)] as i32 / 16;
            if mv.flag.is_capture() {
                s += SEE_VALUE[victim(pos, mv)] * 8;
            }
            s += match promo {
                Some(Piece::Queen) => 8000,
                Some(_) => -20_000,
                None => 0,
            };
            p.scores[i] = s;
        }
    }

    fn score_quiets(&self, pos: &Position, cx: &QuietContext, p: &mut Picker) {
        let killer = self.frames[cx.ply + BEFORE].killer;
        let ksq = pos.king_sq(pos.stm.flip());
        let (diag, line) = (bishop_attacks(ksq, pos.all), rook_attacks(ksq, pos.all));
        let prior = super::quiet_prior::PriorCtx::new(pos);
        let checks = [pawn_attacks(pos.stm.flip(), ksq), knight_attacks(ksq), diag, line, diag | line, 0];
        for i in 0..p.list.len() {
            let mv = p.list.get(i);
            let piece = mover(pos, mv);
            let (from, to) = (1u64 << mv.from, 1u64 << mv.to);
            let mut s = self.quiet_history(cx, piece, mv);
            if killer == Some(mv) {
                s += 16_000;
            }
            if checks[piece] & to != 0 && see_ge(pos, mv, -75) {
                s += 8000;
            }
            s += prior.score(pos, Piece::ALL[piece], mv);
            // Save a piece that a cheaper one attacks, and do not walk into such an attack.
            const RISK: [i32; 6] = [0, 7000, 7000, 11_000, 16_000, 0];
            if cx.lesser[piece] & from != 0 {
                s += RISK[piece];
            }
            if cx.lesser[piece] & to != 0 {
                s -= RISK[piece];
            }
            p.scores[i] = s;
        }
    }

    /// The next pseudo-legal move, best first, with its ordering score.
    fn next_move(
        &self,
        pos: &Position,
        info: &NodeInfo,
        cx: Option<&QuietContext>,
        p: &mut Picker,
    ) -> Option<(Move, i32)> {
        loop {
            match p.stage {
                Stage::Table => {
                    p.stage = Stage::GenerateNoisy;
                    return p.table_move.map(|m| (m, 0));
                }
                Stage::GenerateNoisy => {
                    generate_noisy_to(pos, info.target, &mut p.list);
                    self.score_noisy(pos, p);
                    p.stage = Stage::GoodNoisy;
                }
                Stage::GoodNoisy => match p.select() {
                    Some((mv, s)) => {
                        if Some(mv) == p.table_move {
                            continue;
                        }
                        // History can excuse a slightly losing capture or damn an even one.
                        if s < -10_000 || !see_ge(pos, mv, p.threshold - s / 64) {
                            p.bad.push(mv);
                            continue;
                        }
                        return Some((mv, s));
                    }
                    None => p.stage = Stage::GenerateQuiet,
                },
                Stage::GenerateQuiet => {
                    p.stage = Stage::BadNoisy;
                    if let (Some(cx), false) = (cx, p.skip_quiets) {
                        p.list = MoveList::new();
                        p.next = 0;
                        generate_quiet_to(pos, info.target, info.checkers != 0, &mut p.list);
                        self.score_quiets(pos, cx, p);
                        p.stage = Stage::Quiet;
                    }
                }
                Stage::Quiet => {
                    if p.skip_quiets {
                        p.stage = Stage::BadNoisy;
                        continue;
                    }
                    match p.select() {
                        Some((mv, s)) => {
                            if Some(mv) != p.table_move {
                                return Some((mv, s));
                            }
                        }
                        None => p.stage = Stage::BadNoisy,
                    }
                }
                Stage::BadNoisy => {
                    // Quiescence never asks for these.
                    if cx.is_some() && p.next_bad < p.bad.len() {
                        p.next_bad += 1;
                        return Some((p.bad.get(p.next_bad - 1), -30_000));
                    }
                    p.stage = Stage::Done;
                }
                Stage::Done => return None,
            }
        }
    }

    // ── tree ─────────────────────────────────────────────────────────────────

    fn play(&mut self, pos: &mut Position, mv: Move, ply: usize) {
        let piece = mover(pos, mv);
        let follow = (pos.stm.index() * 6 + piece) * 64 + mv.to as usize;
        let f = self.at(ply);
        f.mv = Some(mv);
        f.follow = follow;
        pos.make(mv);
        self.table.prefetch(pos.hash);
    }

    fn is_draw(&self, pos: &Position) -> bool {
        pos.is_repetition()
            || crate::eval::insufficient_material(pos)
            || pos.halfmove >= 100
                && (NodeInfo::new(pos).checkers == 0
                    || !generate_legal_list(&mut pos.clone()).is_empty())
    }

    #[allow(clippy::too_many_arguments)]
    fn node<const PV: bool>(
        &mut self,
        pos: &mut Position,
        mut depth: i32,
        mut alpha: i32,
        mut beta: i32,
        ply: usize,
        cut: bool,
    ) -> i32 {
        if depth <= 0 {
            return self.quiesce::<PV>(pos, alpha, beta, ply);
        }
        if self.out_of_time() {
            return 0;
        }
        self.tel.nodes += 1;
        self.tel.main_nodes += 1;
        self.pv[ply].clear();
        let root = ply == 0;
        if !root {
            if self.is_draw(pos) {
                return 0;
            }
            if ply >= MAX_PLY - 1 {
                return self.evaluate(pos, ply);
            }
            alpha = alpha.max(ply as i32 - MATE);
            beta = beta.min(MATE - 1 - ply as i32);
            if alpha >= beta {
                return alpha;
            }
        }

        let excluded = self.at(ply).excluded;
        let key = pos.hash;
        let hit = if excluded.is_none() { self.table.probe(key, ply) } else { None };
        self.tel.tt_probes += 1;
        self.tel.tt_entries += hit.is_some() as u64;
        if let Some(h) = hit {
            let enough = match h.bound {
                Bound::Exact => true,
                Bound::Lower => h.score >= beta,
                Bound::Upper => h.score <= alpha,
                Bound::None => false,
            };
            if !PV && h.depth >= depth && enough && pos.halfmove < 90 {
                self.tel.tt_cutoffs += 1;
                return h.score;
            }
        }
        let on_pv = PV || hit.is_some_and(|h| h.pv);

        if let (false, Some(tb)) = (root, &self.tb) {
            if excluded.is_none() && pos.castling == 0 && pos.all.count_ones() <= tb.max_pieces() {
                if let Some(wdl) = tb.probe_wdl(pos) {
                    let score = match wdl {
                        pyrrhic_rs::WdlProbeResult::Win => TB_WIN - ply as i32,
                        pyrrhic_rs::WdlProbeResult::Loss => ply as i32 - TB_WIN,
                        _ => 0,
                    };
                    return score;
                }
            }
        }

        let info = NodeInfo::new(pos);
        let in_check = info.checkers != 0;
        let table_move =
            hit.and_then(|h| h.mv).filter(|&m| is_pseudo_legal(pos, m) && info.legal(pos, m));
        let table_noisy = table_move.is_some_and(|m| !is_quiet(m));

        let mut raw = NO_EVAL;
        let correction = if in_check { 0 } else { self.correction(pos, ply) };
        let mut guess = NO_EVAL; // static evaluation, sharpened by the table's score
        if !in_check {
            raw = match hit {
                Some(h) if h.eval != NO_EVAL => h.eval,
                _ => self.evaluate(pos, ply),
            };
            let eval = (raw + correction).clamp(-EVAL_LIMIT, EVAL_LIMIT);
            self.at(ply).eval = eval;
            guess = eval;
            if hit.is_none() && excluded.is_none() {
                // Keep the evaluation, in case the search comes back here.
                self.table.store(key, self.generation, ply, Hit {
                    mv: None,
                    score: 0,
                    eval: raw,
                    depth: 0,
                    bound: Bound::None,
                    pv: on_pv,
                });
            }
            if let Some(h) = hit {
                let usable = match h.bound {
                    Bound::Exact => true,
                    Bound::Lower => h.score > eval,
                    Bound::Upper => h.score < eval,
                    Bound::None => false,
                };
                if usable && h.score.abs() < TB_WIN - 1000 {
                    guess = h.score;
                }
            }
        } else {
            self.at(ply).eval = NO_EVAL;
        }
        let eval = self.at(ply).eval;
        let back = |s: &Self, n: usize| s.frames[ply + BEFORE - n].eval;
        let improving = !in_check
            && match (back(self, 2), back(self, 4)) {
                (NO_EVAL, NO_EVAL) => true,
                (NO_EVAL, e) | (e, _) => eval > e,
            };
        let before = self.frames[ply + BEFORE - 1];
        if !root && !in_check && excluded.is_none() && before.eval != NO_EVAL {
            // How much better the last move made things for the side that played it.
            let swing = -(before.eval + eval);
            if let Some(slot) = before.quiet_slot {
                learn(&mut self.tables.quiet[slot], (swing * 5).clamp(-1200, 1200) + 50);
            }
            // The reduction was decided before the move was seen. Correct it.
            if before.reduction >= 2 && swing >= -20 {
                depth += 1;
            } else if before.reduction >= 1 && depth >= 2 && swing < -110 {
                depth -= 1;
            }
        }
        self.at(ply + 1).cutoffs = 0;
        self.at(ply + 1).killer = None;
        self.at(ply + 1).excluded = None;
        if !root {
            self.at(ply).double_extensions = self.frames[ply + BEFORE - 1].double_extensions;
        }

        if !PV && !in_check && excluded.is_none() {
            // So far below alpha that only tactics can help.
            if depth <= 4 && guess + 220 * depth + 80 * depth * depth < alpha && alpha < 2000 {
                let score = self.quiesce::<false>(pos, alpha, alpha + 1, ply);
                if score <= alpha {
                    return score;
                }
            }
            // So far above beta that the opponent has no way back.
            if depth <= 9
                && guess - 50 * (depth - improving as i32) - correction.abs() / 2 >= beta
                && guess < TB_WIN - 1000
                && beta > -MATE_BOUND
                && (table_move.is_none() || table_noisy)
            {
                self.tel.rfp_cutoffs += 1;
                return beta + (guess - beta) / 3;
            }
            // Pass the turn: if that is still too good, a real move is as well.
            if cut
                && guess >= beta
                && eval >= beta + 170 - 22 * depth
                && depth >= 3
                && has_pieces(pos)
                && beta > -MATE_BOUND
                && ply >= self.null_floor
                && self.frames[ply + BEFORE - 1].mv.is_some()
            {
                self.tel.null_attempts += 1;
                let r = 4 + depth / 3 + ((guess - beta) / 200).min(3);
                let f = self.at(ply);
                f.mv = None;
                f.follow = usize::MAX;
                f.quiet_slot = None;
                let undo = pos.make_null();
                self.table.prefetch(pos.hash);
                let score = -self.node::<false>(pos, depth - r, -beta, 1 - beta, ply + 1, false);
                pos.unmake_null(undo);
                if self.aborted.is_some() {
                    return 0;
                }
                if score >= beta {
                    let score = if score >= TB_WIN - 1000 { beta } else { score };
                    if depth < 14 || self.null_floor > 0 {
                        self.tel.null_cutoffs += 1;
                        return score;
                    }
                    // Deep cutoffs are checked by a search that may not pass, for zugzwang.
                    self.null_floor = ply + (depth - r).max(1) as usize * 3 / 4;
                    let check = self.node::<false>(pos, depth - r, beta - 1, beta, ply, false);
                    self.null_floor = 0;
                    if check >= beta {
                        self.tel.null_cutoffs += 1;
                        return score;
                    }
                }
            }
            // The table already holds a score far above beta from a slightly shallower search.
            if let Some(h) = hit {
                let far = beta + 350;
                if matches!(h.bound, Bound::Lower | Bound::Exact)
                    && h.depth >= depth - 4
                    && h.score >= far
                    && h.score < TB_WIN - 1000
                    && beta.abs() < TB_WIN - 1000
                {
                    return far;
                }
            }
            // A capture that beats beta by a margin at low depth will do so at full depth.
            let raised = beta + 190 - 50 * improving as i32;
            if depth >= 5
                && beta.abs() < TB_WIN - 1000
                && !hit.is_some_and(|h| h.depth >= depth - 3 && h.score < raised)
            {
                let mut picker = Picker::new(table_move.filter(|_| table_noisy), raised - eval);
                while let Some((mv, _)) = self.next_move(pos, &info, None, &mut picker) {
                    if !info.legal(pos, mv) || !see_ge(pos, mv, raised - eval) {
                        continue;
                    }
                    self.at(ply).quiet_slot = None;
                    self.play(pos, mv, ply);
                    let mut score = -self.quiesce::<false>(pos, -raised, 1 - raised, ply + 1);
                    if score >= raised {
                        score =
                            -self.node::<false>(pos, depth - 4, -raised, 1 - raised, ply + 1, !cut);
                    }
                    pos.unmake();
                    if self.aborted.is_some() {
                        return 0;
                    }
                    if score >= raised {
                        self.tel.probcut_cutoffs += 1;
                        self.table.store(key, self.generation, ply, Hit {
                            mv: Some(mv), score, eval: raw, depth: depth - 3,
                            bound: Bound::Lower, pv: on_pv,
                        });
                        return score;
                    }
                }
            }
        }

        // Without a table move the ordering is poor, so a cheaper search comes first.
        if depth >= 4 && table_move.is_none() && (PV || cut) && excluded.is_none() {
            depth -= 1;
        }

        let cx = self.context(pos, ply);
        let mut picker = Picker::new(table_move, 0);
        let (mut quiets, mut captures) = (MoveList::new(), MoveList::new());
        let (mut best, mut best_move) = (-INF, None);
        let start_alpha = alpha;
        let mut count = 0;
        let us_pieces = has_pieces(pos);
        let enemy_king = pos.king_sq(pos.stm.flip());

        while let Some((mv, order)) = self.next_move(pos, &info, Some(&cx), &mut picker) {
            if Some(mv) == excluded || !info.legal(pos, mv) {
                continue;
            }
            if root && matches!(self.root_scope, RootScope::Only(only) if only != mv) {
                continue;
            }
            count += 1;
            let quiet = is_quiet(mv);
            let piece = mover(pos, mv);
            let history = if quiet {
                self.quiet_history(&cx, piece, mv)
            } else {
                self.tables.capture[Self::capture_slot(pos, mv)] as i32
            };
            let mut r = self.reduction(depth, count, quiet);

            if !root && best > -MATE_BOUND && us_pieces {
                let d = (depth - 1 - (r - history * 1024 / 12_000) / 1024).max(0);
                if quiet {
                    if count >= (6 + depth * depth) / (2 - improving as i32) {
                        picker.skip_quiets = true;
                    }
                    let near = {
                        let (diag, line) = (
                            bishop_attacks(enemy_king, pos.all),
                            rook_attacks(enemy_king, pos.all),
                        );
                        let from = match piece {
                            0 => pawn_attacks(pos.stm.flip(), enemy_king),
                            1 => knight_attacks(enemy_king),
                            2 => diag,
                            3 => line,
                            4 => diag | line,
                            _ => 0,
                        };
                        from & 1 << mv.to != 0
                    };
                    if !in_check && !near && d <= 8 && eval + 50 + 70 * d <= alpha {
                        picker.skip_quiets = true;
                        continue;
                    }
                    if d <= 5 && history < -4300 * depth {
                        continue;
                    }
                    if !see_ge(pos, mv, -26 * d * d) {
                        continue;
                    }
                } else if order < 0 && !see_ge(pos, mv, -80 * depth) {
                    continue;
                }
            }

            // Is the table move the only good one? Then look deeper into it.
            let mut extension = 0;
            if let Some(h) = hit {
                if !root
                    && depth >= 6
                    && Some(mv) == table_move
                    && excluded.is_none()
                    && h.depth >= depth - 3
                    && matches!(h.bound, Bound::Lower | Bound::Exact)
                    && h.score.abs() < TB_WIN - 1000
                    && ply < MAX_PLY / 2 + 40
                {
                    let bar = h.score - depth * 3 / 2 - 8 * (on_pv && !PV) as i32;
                    self.at(ply).excluded = Some(mv);
                    let score = self.node::<false>(pos, (depth - 1) * 3 / 8, bar - 1, bar, ply, cut);
                    self.at(ply).excluded = None;
                    if self.aborted.is_some() {
                        return 0;
                    }
                    if score < bar {
                        extension = 1;
                        if !PV && score < bar - 18 && self.at(ply).double_extensions < 8 {
                            extension = 2;
                        }
                    } else if bar >= beta {
                        return bar;
                    } else if h.score >= beta {
                        extension = -2;
                    } else if cut {
                        extension = -1;
                    }
                }
            }

            let nodes_before = self.tel.nodes;
            self.at(ply).double_extensions += (extension == 2) as u32;
            self.at(ply).quiet_slot = quiet.then(|| Self::quiet_slot(&cx, mv));
            self.play(pos, mv, ply);
            let gives_check =
                is_square_attacked(pos, enemy_king, pos.stm.flip(), pos.all);
            let full = depth - 1 + extension;
            let mut score = -INF;
            if depth >= 2 && count > 1 + PV as i32 && (quiet || order < 0 || !on_pv) {
                r += 1024 * cut as i32 + 512 * cut as i32;
                r += 900 * !improving as i32;
                r += 900 * (table_noisy && quiet) as i32;
                r += 700 * (self.at(ply + 1).cutoffs > 3) as i32;
                r -= 900 * on_pv as i32;
                r -= 500 * PV as i32;
                r -= 1200 * gives_check as i32;
                r -= 800 * in_check as i32;
                r -= correction.abs() * 8;
                r -= history * 1024 / if quiet { 9000 } else { 9000 };
                let reduced = (full - r.div_euclid(1024)).clamp(1, full.max(1) + PV as i32);
                self.at(ply).reduction = full - reduced;
                self.tel.lmr_reductions += 1;
                score = -self.node::<false>(pos, reduced, -alpha - 1, -alpha, ply + 1, true);
                self.at(ply).reduction = 0;
                if score > alpha && reduced < full {
                    self.tel.lmr_researches += 1;
                    let mut d = full;
                    d += (score > best + 45 + 2 * full && reduced < full - 1) as i32;
                    d -= (score < best + 10) as i32;
                    if d > reduced {
                        score = -self.node::<false>(pos, d, -alpha - 1, -alpha, ply + 1, !cut);
                    }
                    if quiet && self.aborted.is_none() {
                        let bonus = if score > alpha { 150 * depth } else { -120 * depth };
                        let to = piece * 64 + mv.to as usize;
                        for b in [1, 2] {
                            if let Some(base) = self.follow_base(ply, b) {
                                learn(&mut self.tables.follow[base + to], bonus.clamp(-1500, 1500));
                            }
                        }
                    }
                }
            } else if !PV || count > 1 {
                score = -self.node::<false>(pos, full, -alpha - 1, -alpha, ply + 1, !cut);
            }
            if PV && (count == 1 || score > alpha) {
                score = -self.node::<true>(pos, full, -beta, -alpha, ply + 1, false);
            }
            pos.unmake();
            self.at(ply).double_extensions -= (extension == 2) as u32;
            if self.aborted.is_some() {
                return 0;
            }
            if root {
                let spent = self.tel.nodes - nodes_before;
                match self.root_nodes.iter_mut().find(|(m, _)| *m == mv) {
                    Some((_, n)) => *n += spent,
                    None => self.root_nodes.push((mv, spent)),
                }
            }

            if score > best {
                best = score;
                if score > alpha {
                    best_move = Some(mv);
                    if PV {
                        let (head, tail) = self.pv.split_at_mut(ply + 1);
                        head[ply].clear();
                        head[ply].push(mv);
                        head[ply].extend_from_slice(&tail[0]);
                    }
                    if score >= beta {
                        self.tel.beta_cutoffs += 1;
                        self.tel.first_move_cutoffs += (count == 1) as u64;
                        if quiet {
                            quiets.push(mv);
                        }
                        self.at(ply).cutoffs += 1;
                        self.learn_from_cutoff(pos, &cx, mv, depth, &quiets, &captures);
                        break;
                    }
                    alpha = score;
                }
            }
            if quiet {
                quiets.push(mv);
            } else {
                captures.push(mv);
            }
        }

        if count == 0 {
            return if excluded.is_some() {
                alpha
            } else if in_check {
                ply as i32 - MATE
            } else {
                0
            };
        }
        // Every reply failed, so the move that led here deserves credit.
        if best <= start_alpha && !root {
            if let Some(prev) = self.frames[ply + BEFORE - 1].mv {
                if is_quiet(prev) {
                    {
                        let to = self.frames[ply + BEFORE - 1].follow % 384;
                        for b in [2, 3] {
                            if let Some(base) = self.follow_base(ply, b) {
                                learn(&mut self.tables.follow[base + to], (110 * depth).min(1200));
                            }
                        }
                    }
                }
            }
        }

        if excluded.is_none() {
            let bound = if best >= beta {
                Bound::Lower
            } else if best > start_alpha {
                Bound::Exact
            } else {
                Bound::Upper
            };
            if !in_check
                && best_move.map_or(true, is_quiet)
                && best.abs() < TB_WIN - 1000
                && !(bound == Bound::Lower && best <= eval)
                && !(bound == Bound::Upper && best >= eval)
            {
                self.learn_correction(pos, ply, depth, best - eval);
            }
            if !(root && matches!(self.root_scope, RootScope::Only(_))) {
                self.table.store(key, self.generation, ply, Hit {
                    mv: best_move, score: best, eval: raw, depth, bound, pv: on_pv,
                });
            }
        }
        best
    }

    fn quiesce<const PV: bool>(
        &mut self,
        pos: &mut Position,
        mut alpha: i32,
        beta: i32,
        ply: usize,
    ) -> i32 {
        if self.out_of_time() {
            return 0;
        }
        self.tel.nodes += 1;
        self.tel.q_nodes += 1;
        self.pv[ply].clear();
        self.tel.max_q_depth = self.tel.max_q_depth.max(ply as u32);
        if ply > 0 && self.is_draw(pos) {
            return 0;
        }
        if ply >= MAX_PLY - 1 {
            return self.evaluate(pos, ply);
        }
        let key = pos.hash;
        let hit = self.table.probe(key, ply);
        if let (Some(h), false) = (hit, PV) {
            let enough = match h.bound {
                Bound::Exact => true,
                Bound::Lower => h.score >= beta,
                Bound::Upper => h.score <= alpha,
                Bound::None => false,
            };
            if enough {
                self.tel.tt_cutoffs += 1;
                return h.score;
            }
        }
        let info = NodeInfo::new(pos);
        let in_check = info.checkers != 0;
        let mut raw = NO_EVAL;
        let mut best = ply as i32 - MATE;
        let mut futility = -INF;
        if !in_check {
            raw = match hit {
                Some(h) if h.eval != NO_EVAL => h.eval,
                _ => self.evaluate(pos, ply),
            };
            best = (raw + self.correction(pos, ply)).clamp(-EVAL_LIMIT, EVAL_LIMIT);
            if let Some(h) = hit {
                let usable = match h.bound {
                    Bound::Exact => true,
                    Bound::Lower => h.score > best,
                    Bound::Upper => h.score < best,
                    Bound::None => false,
                };
                if usable && h.score.abs() < TB_WIN - 1000 {
                    best = h.score;
                }
            }
            if best >= beta {
                if hit.is_none() {
                    self.table.store(key, self.generation, ply, Hit {
                        mv: None, score: best, eval: raw, depth: 0, bound: Bound::Lower, pv: false,
                    });
                }
                return best;
            }
            alpha = alpha.max(best);
            futility = best + 150;
        }

        let table_move = hit.and_then(|h| h.mv).filter(|&m| {
            (in_check || !is_quiet(m)) && is_pseudo_legal(pos, m) && info.legal(pos, m)
        });
        let cx = in_check.then(|| self.context(pos, ply));
        let mut picker = Picker::new(table_move, 0);
        let mut best_move = None;
        let mut count = 0;
        while let Some((mv, _)) = self.next_move(pos, &info, cx.as_ref(), &mut picker) {
            if !info.legal(pos, mv) {
                continue;
            }
            count += 1;
            if best > -MATE_BOUND {
                if in_check {
                    // One evasion that is not mated is enough to skip the quiet rest.
                    picker.skip_quiets = true;
                    if is_quiet(mv) && count > 2 {
                        continue;
                    }
                } else if mv.flag.promo_piece().is_none() {
                    let gain = futility + SEE_VALUE[victim(pos, mv)];
                    if gain <= alpha && !see_ge(pos, mv, 1) {
                        best = best.max(futility.min(alpha));
                        continue;
                    }
                    if gain + 100 <= alpha {
                        best = best.max(gain.min(alpha));
                        continue;
                    }
                }
            }
            self.tel.q_capture_nodes += mv.flag.is_capture() as u64;
            self.play(pos, mv, ply);
            let score = -self.quiesce::<PV>(pos, -beta, -alpha, ply + 1);
            pos.unmake();
            if self.aborted.is_some() {
                return 0;
            }
            if score > best {
                best = score;
                if score > alpha {
                    best_move = Some(mv);
                    if PV {
                        let (head, tail) = self.pv.split_at_mut(ply + 1);
                        head[ply].clear();
                        head[ply].push(mv);
                        head[ply].extend_from_slice(&tail[0]);
                    }
                    if score >= beta {
                        break;
                    }
                    alpha = score;
                }
            }
        }
        // Stalemate is not looked for here; the main search handles it one ply up.
        self.table.store(key, self.generation, ply, Hit {
            mv: best_move,
            score: best,
            eval: raw,
            depth: 0,
            bound: if best >= beta { Bound::Lower } else { Bound::Upper },
            pv: hit.is_some_and(|h| h.pv),
        });
        best
    }

    // ── iterative deepening ──────────────────────────────────────────────────

    /// Search with `opts.threads` threads. This thread's result is the answer; the helpers
    /// contribute through the shared table and stop when it is done.
    pub(super) fn search(&mut self, pos: &mut Position, opts: SearchOptions) -> SearchResult {
        // A node budget promises repeatable results, which only one thread can give.
        if opts.threads <= 1 || opts.max_nodes.is_some() {
            return self.search_alone(pos, opts);
        }
        let mut helpers = std::mem::take(&mut self.helpers);
        while helpers.len() < opts.threads - 1 {
            helpers.push(NoNet { table: Arc::clone(&self.table), ..NoNet::with_table(1) });
        }
        helpers.truncate(opts.threads - 1);
        let stop = Arc::new(AtomicBool::new(false));
        let free = SearchOptions { max_time_ms: None, soft_time_ms: None, ..opts };
        let result = std::thread::scope(|scope| {
            let handles: Vec<_> = helpers
                .iter_mut()
                .map(|h| {
                    h.set_limits(self.root_scope, self.tb.clone(), Some(Arc::clone(&stop)));
                    h.generation = self.generation;
                    let mut pos = pos.clone();
                    scope.spawn(move || h.search_alone(&mut pos, free).telemetry.nodes)
                })
                .collect();
            let mut result = self.search_alone(pos, opts);
            stop.store(true, Relaxed);
            for h in handles {
                result.telemetry.nodes += h.join().unwrap_or(0);
            }
            result
        });
        self.helpers = helpers;
        result
    }

    fn search_alone(&mut self, pos: &mut Position, opts: SearchOptions) -> SearchResult {
        let started = Instant::now();
        self.deadline = opts.max_time_ms.map(|ms| started + std::time::Duration::from_millis(ms));
        self.max_nodes = opts.max_nodes.unwrap_or(u64::MAX);
        if opts.small_net != self.views.is_some() {
            self.views = opts.small_net.then(|| Views::new(&NET, MAX_PLY));
            self.evaluator = Evaluator::default();
        }
        self.aborted = None;
        self.tel = Telemetry::default();
        self.generation = self.generation.wrapping_add(1) & 31;
        self.frames.fill(EMPTY_FRAME);
        self.root_nodes.clear();
        self.null_floor = 0;

        let mut legal = generate_legal_list(pos);
        if let RootScope::Only(only) = self.root_scope {
            legal.retain(|&m| m == only);
        }
        let mut result = SearchResult {
            best_move: legal.as_slice().first().copied(),
            score_cp: 0,
            mate: None,
            pv: legal.as_slice().first().map(|&m| vec![m]).unwrap_or_default(),
            depth: 0,
            telemetry: self.tel,
            iterations: Vec::new(),
            root_order: legal.as_slice().to_vec(),
            attempted_depth: 0,
            termination: SearchTermination::DepthLimit,
            result_source: SearchResultSource::NoCompletedIteration,
            partial_iteration: None,
        };
        if legal.is_empty() {
            if NodeInfo::new(pos).checkers != 0 {
                result.score_cp = -MATE_SCORE;
                result.mate = Some(0);
            }
            return result;
        }

        let max_depth = opts.depth.clamp(1, MAX_PLY as u32 - 20) as i32;
        let mut score: i32 = 0;
        let (mut stable, mut last_best) = (0, None);
        let mut past = [0i32; MAX_PLY + 1];
        for depth in 1..=max_depth {
            result.attempted_depth = depth as u32;
            let mut width = 14 + score.abs() / 40;
            let (mut a, mut b) = if depth >= 4 && score.abs() < 5000 {
                (score - width, score + width)
            } else {
                (-INF, INF)
            };
            let mut trim = 0;
            let found = loop {
                let s = self.node::<true>(pos, (depth - trim).max(1), a, b, 0, false);
                if self.aborted.is_some() {
                    break None;
                }
                if s <= a && a > -INF {
                    b = (a + b) / 2;
                    a = (s - width).max(-INF);
                    trim = 0;
                    self.tel.aspiration_researches += 1;
                } else if s >= b && b < INF {
                    b = (s + width).min(INF);
                    trim = (trim + 1).min(3);
                    self.tel.aspiration_researches += 1;
                    // Remember the move that failed high in case time runs out.
                    if let Some(&m) = self.pv[0].first() {
                        result.best_move = Some(m);
                        result.pv = self.pv[0].clone();
                    }
                } else {
                    break Some(s);
                }
                width += width / 2;
                if width > 1200 {
                    (a, b) = (-INF, INF);
                }
            };
            let Some(s) = found else {
                // The first root move was searched before any other, so a better one found in
                // a cut-off iteration is a real improvement.
                if let Some(&m) = self.pv[0].first() {
                    result.best_move = Some(m);
                    result.pv = self.pv[0].clone();
                }
                result.termination = self.aborted.unwrap_or(SearchTermination::HardTime);
                break;
            };
            score = s;
            self.tel.elapsed_ms = started.elapsed().as_millis() as u64;
            let pv = self.pv[0].clone();
            let best = pv.first().copied().or(result.best_move);
            (result.score_cp, result.mate) = public_score(s);
            result.best_move = best;
            result.depth = depth as u32;
            result.pv = pv.clone();
            result.result_source = SearchResultSource::CompletedIteration;
            result.iterations.push(SearchIteration {
                depth: depth as u32,
                best_move: best,
                score_cp: result.score_cp,
                nodes: self.tel.nodes,
                time_ms: self.tel.elapsed_ms,
                pv,
            });
            if s.abs() > MATE_BOUND && depth > 2 * (MATE - s.abs()) + 2 {
                result.termination = SearchTermination::ProvenMate;
                break;
            }
            past[depth as usize] = s;
            stable = if best == last_best { stable + 1 } else { 0 };
            last_best = best;
            if let Some(soft) = opts.soft_time_ms {
                let on_best = self.root_nodes.iter().find(|(m, _)| Some(*m) == best);
                let share = on_best.map_or(0.5, |x| x.1 as f64 / self.tel.nodes.max(1) as f64);
                let settle = [1.9, 1.35, 1.05, 0.88, 0.78][stable.min(4)];
                // Take longer when the score is falling, within this search or since the last.
                let since_last = self.last_score.map_or(-50, |l| l - s);
                let drop = (past[(depth as usize).saturating_sub(4)] - s).max(since_last);
                let fall = (1.0 + drop as f64 / 100.0).clamp(0.85, 1.6);
                let target = soft as f64 * settle * fall * (1.9 - 1.35 * share);
                if depth >= 5 && self.tel.elapsed_ms as f64 >= target {
                    result.termination = SearchTermination::SoftTime;
                    break;
                }
            }
        }
        self.tel.elapsed_ms = started.elapsed().as_millis() as u64;
        result.telemetry = self.tel;
        self.last_score = Some(score);
        result
    }
}

/// The score in the units the rest of the engine reports: centipawns, or a mate distance.
fn public_score(s: i32) -> (i32, Option<i32>) {
    if s.abs() > MATE_BOUND {
        let plies = MATE - s.abs();
        let moves = (plies + 1) / 2;
        ((MATE_SCORE - plies) * s.signum(), Some(moves * s.signum()))
    } else {
        (s, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_entries_round_trip() {
        let t = Table::new(1);
        let mv = Some(Move::new(52, 60, MoveFlag::PromoQ));
        for (score, ply) in [(37, 5), (-MATE + 9, 7), (MATE - 9, 7), (-TB_WIN + 4, 4)] {
            let hit = Hit { mv, score, eval: -123, depth: 17, bound: Bound::Lower, pv: true };
            t.store(0xDEAD_BEEF_0123_4567, 3, ply, hit);
            let got = t.probe(0xDEAD_BEEF_0123_4567, ply).unwrap();
            assert_eq!((got.mv, got.score, got.eval, got.depth), (mv, score, -123, 17));
            assert!(got.pv && got.bound == Bound::Lower);
        }
        assert!(t.probe(0xDEAD_BEEF_0123_4568, 0).is_none());
    }
}
