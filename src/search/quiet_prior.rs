//! Learned prior for quiet-move ordering.
//!
//! `quiet_prior.bin` holds one rating per feature, fitted by `fit/ordering.py` to the quiet
//! moves this engine's own searches chose. Unlike history it does not start empty: it scores
//! a quiet move before the search has seen any cutoff.
use crate::attacks::{bishop_attacks, king_attacks, knight_attacks, pawn_attacks, rook_attacks};
use crate::{Color, Move, Piece, Position};

const TO: usize = 768;
const SAFETY: usize = 1536;
const THREAT: usize = 1632;
const COUNT: usize = 1680;

/// In 1/1024 of a natural-log unit.
static RATINGS: [i16; COUNT] = {
    let raw: &[u8; COUNT * 2] = include_bytes!("quiet_prior.bin");
    let mut out = [0; COUNT];
    let mut i = 0;
    while i < COUNT {
        out[i] = i16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
        i += 1;
    }
    out
};

#[inline]
fn rating(i: usize) -> i32 {
    RATINGS[i] as i32
}

/// What every quiet move of one node shares.
#[derive(Clone, Copy)]
pub(super) struct PriorCtx {
    us: Color,
    phase: usize,
    /// Per moving piece: squares attacked by a less valuable enemy piece.
    lesser: [u64; 6],
    every: u64,
    own_pawn: u64,
    /// Per moving piece: squares from which it attacks a more valuable enemy piece, and from
    /// which it gives check. Found once a node from the targets, with the board as it stands,
    /// so a line that the move itself opens is not seen.
    hits: [u64; 6],
    pub(super) checks: [u64; 6],
}

fn squares(mut bb: u64) -> impl Iterator<Item = u8> {
    std::iter::from_fn(move || {
        (bb != 0).then(|| {
            let sq = bb.trailing_zeros() as u8;
            bb &= bb - 1;
            sq
        })
    })
}

fn pawn_map(side: Color, pawns: u64) -> u64 {
    squares(pawns).fold(0, |a, sq| a | pawn_attacks(side, sq))
}

impl PriorCtx {
    pub(super) fn new(pos: &Position) -> Self {
        let them = pos.stm.flip();
        let [p, n, b, r, q, k] = pos.pieces[them.index()];
        let pawn = pawn_map(them, p);
        let minor = squares(n).fold(0, |a, sq| a | knight_attacks(sq))
            | squares(b).fold(0, |a, sq| a | bishop_attacks(sq, pos.all));
        let rook = squares(r).fold(0, |a, sq| a | rook_attacks(sq, pos.all));
        let queen = squares(q).fold(0, |a, sq| {
            a | bishop_attacks(sq, pos.all) | rook_attacks(sq, pos.all)
        });
        let king = squares(k).fold(0, |a, sq| a | king_attacks(sq));
        let lesser = [0, pawn, pawn, pawn | minor, pawn | minor | rook, 0];
        PriorCtx::with_attacks(pos, pawn | minor | rook | queen | king, lesser)
    }

    /// `every`: the squares the opponent attacks. `lesser`: those a less valuable enemy piece
    /// attacks, per moving piece.
    pub(super) fn with_attacks(pos: &Position, every: u64, lesser: [u64; 6]) -> Self {
        let us = pos.stm;
        let them = us.flip();
        let [_, n, b, r, q, k] = pos.pieces[them.index()];
        // A pawn attacks a square from where a pawn of the other side there would attack it.
        let knight = |bb| squares(bb).fold(0, |a, sq| a | knight_attacks(sq));
        let line = |bb| squares(bb).fold(0, |a, sq| a | bishop_attacks(sq, pos.all));
        let file = |bb| squares(bb).fold(0, |a, sq| a | rook_attacks(sq, pos.all));
        let (bishop, rook) = (line(k), file(k));
        PriorCtx {
            us,
            phase: usize::from(crate::eval::phase_units(pos) < 12),
            lesser,
            every,
            own_pawn: pawn_map(us, pos.pieces[us.index()][Piece::Pawn.index()]),
            hits: [pawn_map(them, n | b | r | q), knight(r | q), line(r | q), file(q), 0, 0],
            checks: [pawn_map(them, k), knight(k), bishop, rook, bishop | rook, 0],
        }
    }

    #[inline]
    pub(super) fn score(&self, piece: Piece, mv: Move) -> i32 {
        let p = piece.index();
        let (from, to) = (1u64 << mv.from, 1u64 << mv.to);
        let flip = if self.us == Color::White { 0 } else { 56 };
        let base = (self.phase * 6 + p) * 64;
        let bit = |hit: u64, shift: usize| usize::from(hit != 0) << shift;
        let safety = bit(self.lesser[p] & from, 0)
            | bit(self.lesser[p] & to, 1)
            | bit(self.every & to, 2)
            | bit(self.own_pawn & to, 3);
        let threat = bit(self.hits[p] & to, 0) | bit(self.checks[p] & to, 1) | bit(self.every & to, 2);
        rating(base + (mv.from ^ flip) as usize)
            + rating(TO + base + (mv.to ^ flip) as usize)
            + rating(SAFETY + p * 16 + safety)
            + rating(THREAT + p * 8 + threat)
    }
}
