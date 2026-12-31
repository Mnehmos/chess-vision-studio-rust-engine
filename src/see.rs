//! Static Exchange Evaluation (bitboard). Mirrors the legacy TS `see` semantics —
//! occupant value, swap list, x-ray reveal by re-querying sliders through the
//! shrinking occupancy, "a king may not recapture into defense", and minimax of
//! the swap list — so the trained Rung-2 hazard features that depend on SEE stay
//! parity-comparable with the reference engine.
use crate::attacks::attackers_of;
use crate::{Color, Piece, Position};

/// Centipawn piece values. MUST match the TS `PIECE_VALUE` for eval parity.
pub const SEE_VALUE: [i32; 6] = [100, 320, 330, 500, 900, 20000];

fn least_valuable(pieces: &[[u64; 6]; 2], side: Color, attackers: u64) -> Option<(u8, usize)> {
    let s = side.index();
    for p in 0..6 {
        // Piece indices are in ascending value order (pawn..king).
        let bb = pieces[s][p] & attackers;
        if bb != 0 {
            return Some((bb.trailing_zeros() as u8, p));
        }
    }
    None
}

/// SEE for `from -> to`, centipawns from the side-to-move's perspective.
/// Positive ⇒ the mover comes out ahead in the capture sequence on `to`.
pub fn see(pos: &Position, from: u8, to: u8) -> i32 {
    let us = pos.stm;
    let moving = match pos.piece_at(from) {
        Some((c, p)) if c == us => p,
        _ => return 0,
    };
    let mut pieces = pos.pieces; // working copy of the piece sets
    let mut occ = pos.all;
    let mut gain = [0i32; 32];

    // Value captured on `to` (0 if empty — quiet move).
    gain[0] = match pos.piece_at(to) {
        Some((c, p)) => {
            pieces[c.index()][p.index()] &= !(1u64 << to);
            SEE_VALUE[p.index()]
        }
        None => 0,
    };

    // An en-passant capture lands on an empty square: the victim is the pawn on
    // the passed square (`to ^ 8`), which must leave the board — and the
    // occupancy — before the swap loop, or it would shadow sliders through its
    // square and deflate the score.
    if moving == Piece::Pawn
        && pos.piece_at(to).is_none()
        && crate::file_of(from) != crate::file_of(to)
    {
        let them = us.flip();
        let victim_sq = to ^ 8;
        if pos.piece_at(victim_sq) == Some((them, Piece::Pawn)) {
            gain[0] = SEE_VALUE[Piece::Pawn.index()];
            pieces[them.index()][Piece::Pawn.index()] &= !(1u64 << victim_sq);
            occ &= !(1u64 << victim_sq);
        }
    }

    // The mover leaves `from` and now stands on `to`.
    pieces[us.index()][moving.index()] &= !(1u64 << from);
    occ &= !(1u64 << from);
    occ |= 1u64 << to; // a piece always occupies `to` during the exchange
    let mut standing = SEE_VALUE[moving.index()];
    let mut side = us.flip();
    let mut d = 0usize;

    loop {
        let attackers = attackers_of(&pieces, to, side, occ);
        let (lva_sq, lva_p) = match least_valuable(&pieces, side, attackers) {
            Some(x) => x,
            None => break,
        };
        // A king may not recapture if the other side still defends `to`.
        if lva_p == Piece::King.index() && attackers_of(&pieces, to, side.flip(), occ) != 0 {
            break;
        }
        d += 1;
        gain[d] = standing - gain[d - 1];
        standing = SEE_VALUE[lva_p];
        pieces[side.index()][lva_p] &= !(1u64 << lva_sq);
        occ &= !(1u64 << lva_sq);
        side = side.flip();
        if d >= 31 {
            break;
        }
    }

    // Minimax: each side stops capturing once it stops gaining.
    while d > 0 {
        gain[d - 1] = -((-gain[d - 1]).max(gain[d]));
        d -= 1;
    }
    gain[0]
}

/// MVV-LVA ordering score for a capture (heavy on victim value, light on attacker).
#[inline]
pub fn mvv_lva(victim: Piece, attacker: Piece) -> i32 {
    SEE_VALUE[victim.index()] * 16 - SEE_VALUE[attacker.index()]
}

/// Does the exchange started by `mv` win at least `threshold` centipawns? Same swap rules as
/// `see`, but it stops as soon as the answer is known. A promotion counts as a plain pawn move.
pub fn see_ge(pos: &Position, mv: crate::Move, threshold: i32) -> bool {
    use crate::attacks::{bishop_attacks, rook_attacks};
    use crate::MoveFlag;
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
