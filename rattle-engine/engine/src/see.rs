//! Who comes out ahead when both sides keep capturing on one square.
use crate::attacks::{attackers_of, bishop_attacks, rook_attacks};
use crate::{Color, MoveFlag, Position};

/// Centipawn piece values.
pub const SEE_VALUE: [i32; 6] = [100, 320, 330, 500, 900, 20000];

/// Does the exchange started by `mv` win at least `threshold` centipawns? It stops as soon as
/// the answer is known. A promotion counts as a plain pawn move.
pub fn see_ge(pos: &Position, mv: crate::Move, threshold: i32) -> bool {
    if matches!(mv.flag, MoveFlag::KingCastle | MoveFlag::QueenCastle) {
        return threshold <= 0;
    }
    let us = pos.stm;
    let value = |sq: u8| pos.piece_at(sq).map_or(0, |(_, p)| SEE_VALUE[p.index()]);
    let mut occ = pos.all & !(1u64 << mv.from) | 1u64 << mv.to;
    let captured = if mv.flag == MoveFlag::EnPassant {
        occ &= !(1u64 << (mv.to ^ 8));
        SEE_VALUE[0]
    } else {
        value(mv.to)
    };
    // `balance` is the result for the side that just moved if its piece is then lost.
    let mut balance = captured - threshold;
    if balance < 0 {
        return false;
    }
    balance -= value(mv.from);
    if balance >= 0 {
        return true;
    }
    let both = |p: usize| pos.pieces[0][p] | pos.pieces[1][p];
    let diagonal = both(2) | both(4);
    let straight = both(3) | both(4);
    let mut attackers = (attackers_of(&pos.pieces, mv.to, Color::White, occ)
        | attackers_of(&pos.pieces, mv.to, Color::Black, occ))
        & occ;
    let mut side = us.flip();
    loop {
        let mine = attackers & pos.occ[side.index()];
        if mine == 0 {
            break;
        }
        let mut p = 0;
        while pos.pieces[side.index()][p] & mine == 0 {
            p += 1;
        }
        if p == 5 && attackers & pos.occ[side.flip().index()] != 0 {
            break; // the king may not capture a defended piece
        }
        let from = pos.pieces[side.index()][p] & mine;
        occ &= !(from & from.wrapping_neg());
        if p == 0 || p == 2 || p == 4 {
            attackers |= bishop_attacks(mv.to, occ) & diagonal;
        }
        if p == 3 || p == 4 {
            attackers |= rook_attacks(mv.to, occ) & straight;
        }
        attackers &= occ;
        side = side.flip();
        balance = -balance - 1 - SEE_VALUE[p];
        if balance >= 0 {
            break;
        }
    }
    // The side to move at the end is the one that has run out of good captures.
    side != us
}
