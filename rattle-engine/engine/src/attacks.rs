//! Squares a piece attacks. Pawns, knights and kings are looked up; line pieces are worked out
//! from the nearest blockers.
use crate::{Color, Piece, Position};

// Direction order: 0=N 1=S 2=E 3=W 4=NE 5=NW 6=SE 7=SW. (file_delta, rank_delta)
const DIRS: [(i8, i8); 8] = [
    (0, 1),
    (0, -1),
    (1, 0),
    (-1, 0),
    (1, 1),
    (-1, 1),
    (1, -1),
    (-1, -1),
];
const fn on(f: i32, r: i32) -> bool {
    f >= 0 && f < 8 && r >= 0 && r < 8
}

const fn leaper(deltas: &[(i8, i8)]) -> [u64; 64] {
    let mut out = [0u64; 64];
    let mut sq = 0;
    while sq < 64 {
        let mut i = 0;
        while i < deltas.len() {
            let f = sq % 8 + deltas[i].0 as i32;
            let r = sq / 8 + deltas[i].1 as i32;
            if on(f, r) {
                out[sq as usize] |= 1 << (r * 8 + f);
            }
            i += 1;
        }
        sq += 1;
    }
    out
}

const fn build_rays() -> [[u64; 64]; 8] {
    let mut rays = [[0u64; 64]; 8];
    let mut d = 0;
    while d < 8 {
        let mut sq = 0i32;
        while sq < 64 {
            let (df, dr) = (DIRS[d].0 as i32, DIRS[d].1 as i32);
            let (mut f, mut r) = (sq % 8 + df, sq / 8 + dr);
            while on(f, r) {
                rays[d][sq as usize] |= 1 << (r * 8 + f);
                f += df;
                r += dr;
            }
            sq += 1;
        }
        d += 1;
    }
    rays
}

static KNIGHT: [u64; 64] =
    leaper(&[(1, 2), (2, 1), (2, -1), (1, -2), (-1, -2), (-2, -1), (-2, 1), (-1, 2)]);
static KING: [u64; 64] = leaper(&DIRS);
static PAWN: [[u64; 64]; 2] = [leaper(&[(-1, 1), (1, 1)]), leaper(&[(-1, -1), (1, -1)])];
const RAY_TABLE: [[u64; 64]; 8] = build_rays();

#[inline(always)]
pub fn knight_attacks(sq: u8) -> u64 {
    KNIGHT[(sq & 63) as usize]
}
#[inline(always)]
pub fn king_attacks(sq: u8) -> u64 {
    KING[(sq & 63) as usize]
}
#[inline(always)]
pub fn pawn_attacks(color: Color, sq: u8) -> u64 {
    PAWN[color.index()][(sq & 63) as usize]
}

/// What lies on one line through a square, below it and above it.
#[derive(Clone, Copy)]
struct Line {
    lower: u64,
    upper: u64,
}

const fn lines(below: usize, above: usize) -> [Line; 64] {
    let mut out = [Line { lower: 0, upper: 0 }; 64];
    let mut sq = 0;
    while sq < 64 {
        out[sq] = Line { lower: RAY_TABLE[below][sq], upper: RAY_TABLE[above][sq] };
        sq += 1;
    }
    out
}

static FILES: [Line; 64] = lines(1, 0);
static RANKS: [Line; 64] = lines(3, 2);
static RISING: [Line; 64] = lines(7, 4);
static FALLING: [Line; 64] = lines(6, 5);

/// From the nearest blocker below through the nearest one above, both included.
#[inline(always)]
fn slide(line: Line, occ: u64) -> u64 {
    let low = line.lower & occ;
    let high = line.upper & occ;
    let below = u64::MAX << (63 - (low | 1).leading_zeros());
    let above = high & high.wrapping_neg();
    below.wrapping_add(above.wrapping_mul(2)) & (line.lower | line.upper)
}

#[inline(always)]
pub fn bishop_attacks(sq: u8, occ: u64) -> u64 {
    let sq = (sq & 63) as usize;
    slide(RISING[sq], occ) | slide(FALLING[sq], occ)
}
#[inline(always)]
pub fn rook_attacks(sq: u8, occ: u64) -> u64 {
    let sq = (sq & 63) as usize;
    slide(FILES[sq], occ) | slide(RANKS[sq], occ)
}
#[inline(always)]
pub fn queen_attacks(sq: u8, occ: u64) -> u64 {
    bishop_attacks(sq, occ) | rook_attacks(sq, occ)
}

/// Bitboard of all `by`-colored pieces attacking `sq`, given occupancy `occ` and a
/// piece-set `pieces` (the live board OR a SEE scratch set). Sliders re-resolve
/// through `occ`, so removing a piece from `occ` reveals x-ray attackers behind it.
pub fn attackers_of(pieces: &[[u64; 6]; 2], sq: u8, by: Color, occ: u64) -> u64 {
    let bi = by.index();
    // Pawns: sq is hit by a `by` pawn iff such a pawn sits on a square in the
    // OPPOSITE-color pawn-attack set from sq.
    let mut a = pawn_attacks(by.flip(), sq) & pieces[bi][Piece::Pawn.index()];
    a |= knight_attacks(sq) & pieces[bi][Piece::Knight.index()];
    a |= king_attacks(sq) & pieces[bi][Piece::King.index()];
    a |= bishop_attacks(sq, occ)
        & (pieces[bi][Piece::Bishop.index()] | pieces[bi][Piece::Queen.index()]);
    a |= rook_attacks(sq, occ)
        & (pieces[bi][Piece::Rook.index()] | pieces[bi][Piece::Queen.index()]);
    a
}

/// Is `sq` attacked by any piece of color `by`, given occupancy `occ`?
#[inline]
pub fn is_square_attacked(pos: &Position, sq: u8, by: Color, occ: u64) -> bool {
    attackers_of(&pos.pieces, sq, by, occ) != 0
}

const fn build_between() -> [[u64; 64]; 64] {
    let mut out = [[0u64; 64]; 64];
    let mut a = 0;
    while a < 64 {
        let mut d = 0;
        while d < 8 {
            let mut rest = RAY_TABLE[d][a];
            while rest != 0 {
                let b = rest.trailing_zeros() as usize;
                rest &= rest - 1;
                // What the ray from `a` covers up to and including `b`, minus `b`.
                out[a][b] = RAY_TABLE[d][a] & !RAY_TABLE[d][b] & !(1 << b);
            }
            d += 1;
        }
        a += 1;
    }
    out
}
static BETWEEN: [[u64; 64]; 64] = build_between();

/// Squares strictly between `a` and `b` on their shared rank, file or diagonal, or 0 if they
/// do not share one.
#[inline(always)]
pub fn between_mask(a: u8, b: u8) -> u64 {
    BETWEEN[(a & 63) as usize][(b & 63) as usize]
}
