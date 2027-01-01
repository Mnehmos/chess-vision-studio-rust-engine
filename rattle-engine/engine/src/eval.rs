//! The evaluation: a sum of weighted facts about the position.

use crate::bits;
use crate::board::*;
use crate::score::Score;

const MOBILITY: [usize; 6] = [0, 384, 393, 407, 422, 0];
const BISHOP_PAIR: usize = 450;
const PASSED: usize = 451;
const PASSED_BLOCKED: usize = 459;
const OWN_KING_NEAR: usize = 467;
const THEIR_KING_NEAR: usize = 475;
const ISOLATED: usize = 483;
const DOUBLED: usize = 484;
const BACKWARD: usize = 485;
const PHALANX: usize = 486;
const SUPPORTED: usize = 494;
const ROOK_OPEN: usize = 502;
const ROOK_HALF_OPEN: usize = 503;
const SHELTER: usize = 504;
const STORM: usize = 508;
const DANGER: usize = 516;
const PAWN_THREAT: usize = 548;
const MINOR_THREAT: usize = 554;
const ROOK_THREAT: usize = 560;
const HANGING: usize = 566;
const OUTPOST: usize = 567;
const TEMPO: usize = 569;
const KING_OPEN: usize = 570;
pub const TERMS: usize = 571;

const PHASE: [u32; 6] = [0, 1, 1, 2, 4, 0];
const ATTACKER: [usize; 6] = [0, 2, 2, 3, 4, 0];

fn distance(a: usize, b: usize) -> usize {
    let files = (a % 8).abs_diff(b % 8);
    let ranks = (a / 8).abs_diff(b / 8);
    if files > ranks { files } else { ranks }
}

/// All squares on ranks in front of this one, for a side.
fn ahead(side: usize, sq: usize) -> u64 {
    let rank = (sq / 8) as u32;
    if side == 0 { (u64::MAX << (rank * 8)) << 8 } else { !(u64::MAX << (rank * 8)) }
}

fn beside(file: usize) -> u64 {
    let f = bits::FILE_A << file;
    ((f & !bits::FILE_A) >> 1) | ((f & !bits::FILE_H) << 1)
}

struct Attacks {
    by: [u64; 6],
    all: u64,
    twice: u64,
    danger: usize,
}

pub fn evaluate(board: &Board) -> i32 {
    let mut score = Score::new();
    let p = &board.pieces;
    let phase = p[KNIGHT].count_ones() * PHASE[KNIGHT]
        + p[BISHOP].count_ones() * PHASE[BISHOP]
        + p[ROOK].count_ones() * PHASE[ROOK]
        + p[QUEEN].count_ones() * PHASE[QUEEN];
    let white = pieces(board, 0, &mut score);
    let black = pieces(board, 1, &mut score);
    pawns(board, 0, &mut score);
    pawns(board, 1, &mut score);
    king_and_threats(board, 0, &white, &black, &mut score);
    king_and_threats(board, 1, &black, &white, &mut score);
    score.add(board.side, TEMPO, 1);
    let value = score.blend(if phase > 24 { 24 } else { phase as i32 });
    let value = value * (200 - board.quiet_plies.min(100) as i32) / 200;
    if board.side == 0 { value } else { -value }
}

fn pieces(board: &Board, us: usize, score: &mut Score) -> Attacks {
    let them = us ^ 1;
    let occupied = board.occupied();
    let mine = board.of(us, PAWN);
    let theirs = board.of(them, PAWN);
    let their_pawns = bits::pawn_attacks(them, theirs);
    let my_pawns = bits::pawn_attacks(us, mine);
    let king = board.king(us);
    let area = !(their_pawns | mine | (1u64 << king));
    let ring = bits::king(board.king(them));
    let flip = if us == 0 { 0 } else { 56 };

    let mut out = Attacks { by: [0; 6], all: my_pawns, twice: 0, danger: 0 };
    out.by[PAWN] = my_pawns;
    score.add(us, KING * 64 + (king ^ flip), 1);
    out.by[KING] = bits::king(king);
    out.twice |= out.all & out.by[KING];
    out.all |= out.by[KING];

    for piece in KNIGHT..KING {
        let mut men = board.of(us, piece);
        if piece == BISHOP && men & men.wrapping_sub(1) != 0 {
            score.add(us, BISHOP_PAIR, 1);
        }
        while men != 0 {
            let sq = bits::lsb(men);
            men &= men - 1;
            score.add(us, piece * 64 + (sq ^ flip), 1);
            // A slider sees through its own side's sliders of the same lines.
            let through = match piece {
                BISHOP => occupied ^ board.pieces[QUEEN],
                ROOK => occupied ^ board.pieces[QUEEN] ^ board.of(us, ROOK),
                _ => occupied,
            };
            let attacks = attacks_of(piece, sq, through);
            score.add(us, MOBILITY[piece] + (attacks & area).count_ones() as usize, 1);
            out.twice |= out.all & attacks;
            out.all |= attacks;
            out.by[piece] |= attacks;
            let near = (attacks & ring).count_ones() as usize;
            if near > 0 {
                out.danger += ATTACKER[piece] + near;
            }
            if piece == ROOK {
                let file = bits::FILE_A << (sq % 8);
                if mine & file == 0 {
                    score.add(us, if theirs & file == 0 { ROOK_OPEN } else { ROOK_HALF_OPEN }, 1);
                }
            } else if piece <= BISHOP {
                let chasers = ahead(us, sq) & beside(sq % 8) & theirs;
                if my_pawns & (1u64 << sq) != 0 && chasers == 0 && (sq ^ flip) / 8 >= 3 {
                    score.add(us, OUTPOST + piece - KNIGHT, 1);
                }
            }
        }
    }
    out
}

fn pawns(board: &Board, us: usize, score: &mut Score) {
    let them = us ^ 1;
    let mine = board.of(us, PAWN);
    let theirs = board.of(them, PAWN);
    let occupied = board.occupied();
    let guarded = bits::pawn_attacks(us, mine);
    let hit = bits::pawn_attacks(them, theirs);
    let flip = if us == 0 { 0 } else { 56 };
    let mut men = mine;
    while men != 0 {
        let sq = bits::lsb(men);
        men &= men - 1;
        let (file, rank) = (sq % 8, (sq ^ flip) / 8);
        score.add(us, sq ^ flip, 1);
        let front = ahead(us, sq);
        let column = bits::FILE_A << file;
        let sides = beside(file);
        let stop = if us == 0 { (sq + 8) & 63 } else { sq.wrapping_sub(8) & 63 };
        if guarded & (1u64 << sq) != 0 {
            score.add(us, SUPPORTED + rank, 1);
        }
        if mine & sides & (0xFFu64 << (sq / 8 * 8)) != 0 {
            score.add(us, PHALANX + rank, 1);
        }
        if mine & sides == 0 {
            score.add(us, ISOLATED, 1);
        } else if mine & sides & !front == 0 && hit & (1u64 << stop) != 0 {
            score.add(us, BACKWARD, 1);
        }
        if mine & column & front != 0 {
            score.add(us, DOUBLED, 1);
        } else if theirs & front & (column | sides) == 0 {
            score.add(us, PASSED + rank, 1);
            if occupied & (1u64 << stop) != 0 {
                score.add(us, PASSED_BLOCKED + rank, 1);
            }
            if rank >= 3 {
                score.add(us, OWN_KING_NEAR + distance(board.king(us), stop), 1);
                score.add(us, THEIR_KING_NEAR + distance(board.king(them), stop), 1);
            }
        }
    }
}

fn king_and_threats(board: &Board, us: usize, my: &Attacks, their: &Attacks, score: &mut Score) {
    let them = us ^ 1;
    let occupied = board.occupied();
    let king = board.king(us);
    let home = if us == 0 { king / 8 } else { 7 - king / 8 };

    let middle = (king % 8).clamp(1, 6);
    for file in middle - 1..middle + 2 {
        let column = (bits::FILE_A << file) & (ahead(us, king) | (0xFFu64 << (king / 8 * 8)));
        let own = board.of(us, PAWN) & column;
        let foe = board.of(them, PAWN) & column;
        score.add(us, SHELTER + gap(us, own, home).min(3), 1);
        score.add(us, STORM + gap(us, foe, home), 1);
        if own == 0 && foe == 0 {
            score.add(us, KING_OPEN, 1);
        }
    }

    // How much the other side aims at this king.
    let weak = !my.all | (their.twice & !my.twice & (my.by[KING] | my.by[QUEEN]));
    let safe = !board.sides[them] & (!my.all | (weak & their.twice));
    let diagonal = bits::bishop(king, occupied);
    let straight = bits::rook(king, occupied);
    let mut danger = their.danger;
    if bits::knight(king) & their.by[KNIGHT] & safe != 0 {
        danger += 4;
    }
    if diagonal & their.by[BISHOP] & safe != 0 {
        danger += 3;
    }
    if straight & their.by[ROOK] & safe != 0 {
        danger += 5;
    }
    if (diagonal | straight) & their.by[QUEEN] & safe != 0 {
        danger += 4;
    }
    danger += 2 * (my.by[KING] & weak & their.all).count_ones() as usize;
    if board.of(them, QUEEN) == 0 {
        danger /= 2;
    }
    score.add(us, DANGER + danger.min(31), 1);

    for victim in KNIGHT..KING {
        let targets = board.of(them, victim);
        score.add(us, PAWN_THREAT + victim, (targets & my.by[PAWN]).count_ones() as i32);
        score.add(us, MINOR_THREAT + victim, (targets & (my.by[KNIGHT] | my.by[BISHOP])).count_ones() as i32);
        score.add(us, ROOK_THREAT + victim, (targets & my.by[ROOK]).count_ones() as i32);
    }
    let loose = board.sides[them] & my.all & !their.all;
    score.add(us, HANGING, loose.count_ones() as i32);
}

/// How many ranks in front of its home rank the nearest of these pawns is, or 7 if there are none.
fn gap(us: usize, pawns: u64, home: usize) -> usize {
    if pawns == 0 {
        return 7;
    }
    let rank = if us == 0 { bits::lsb(pawns) / 8 } else { (pawns.leading_zeros() / 8) as usize };
    rank.saturating_sub(home)
}
