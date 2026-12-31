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

static RAW: &[u8; COUNT * 2] = include_bytes!("quiet_prior.bin");

/// Ratings are stored in 1/1024 of a natural-log unit.
#[inline]
fn rating(i: usize) -> i32 {
    i16::from_le_bytes([RAW[i * 2], RAW[i * 2 + 1]]) as i32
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
    /// Per moving piece: more valuable enemy pieces.
    higher: [u64; 6],
    king: u64,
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
        let (us, them) = (pos.stm, pos.stm.flip());
        let e = &pos.pieces[them.index()];
        let [p, n, b, r, q, k] = *e;
        let pawn = pawn_map(them, p);
        let minor = squares(n).fold(0, |a, sq| a | knight_attacks(sq))
            | squares(b).fold(0, |a, sq| a | bishop_attacks(sq, pos.all));
        let rook = squares(r).fold(0, |a, sq| a | rook_attacks(sq, pos.all));
        let queen = squares(q).fold(0, |a, sq| {
            a | bishop_attacks(sq, pos.all) | rook_attacks(sq, pos.all)
        });
        let king = squares(k).fold(0, |a, sq| a | king_attacks(sq));
        PriorCtx {
            us,
            phase: usize::from(crate::eval::phase_units(pos) < 12),
            lesser: [0, pawn, pawn, pawn | minor, pawn | minor | rook, 0],
            every: pawn | minor | rook | queen | king,
            own_pawn: pawn_map(us, pos.pieces[us.index()][Piece::Pawn.index()]),
            higher: [n | b | r | q, r | q, r | q, q, 0, 0],
            king: k,
        }
    }

    #[inline]
    pub(super) fn score(&self, pos: &Position, piece: Piece, mv: Move) -> i32 {
        let p = piece.index();
        let (from, to) = (1u64 << mv.from, 1u64 << mv.to);
        let occ = (pos.all ^ from) | to;
        let att = match piece {
            Piece::Pawn => pawn_attacks(self.us, mv.to),
            Piece::Knight => knight_attacks(mv.to),
            Piece::Bishop => bishop_attacks(mv.to, occ),
            Piece::Rook => rook_attacks(mv.to, occ),
            Piece::Queen => bishop_attacks(mv.to, occ) | rook_attacks(mv.to, occ),
            Piece::King => 0,
        };
        let flip = if self.us == Color::White { 0 } else { 56 };
        let base = (self.phase * 6 + p) * 64;
        let bit = |hit: u64, shift: usize| usize::from(hit != 0) << shift;
        let safety = bit(self.lesser[p] & from, 0)
            | bit(self.lesser[p] & to, 1)
            | bit(self.every & to, 2)
            | bit(self.own_pawn & to, 3);
        let threat = bit(att & self.higher[p], 0) | bit(att & self.king, 1) | bit(self.every & to, 2);
        rating(base + (mv.from ^ flip) as usize)
            + rating(TO + base + (mv.to ^ flip) as usize)
            + rating(SAFETY + p * 16 + safety)
            + rating(THREAT + p * 8 + threat)
    }
}
