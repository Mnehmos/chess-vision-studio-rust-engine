//! Attack generation. Leaper attacks (pawn/knight/king) are precomputed tables;
//! sliding attacks (bishop/rook/queen) use a table indexed with BMI2 bit extraction, or the
//! classical ray method where that instruction is missing.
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
// Whether a direction increases the square index (use lsb for the nearest blocker).
const POSITIVE: [bool; 8] = [true, false, true, false, true, true, false, false];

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
static RAYS: [[u64; 64]; 8] = RAY_TABLE;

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

/// Attacks along one ray, stopping at the first blocker.
const fn ray(dir: usize, sq: u8, occ: u64) -> u64 {
    let attack = RAYS_REF[dir][sq as usize];
    let blockers = attack & occ;
    if blockers == 0 {
        return attack;
    }
    let blocker = if POSITIVE[dir] {
        blockers.trailing_zeros()
    } else {
        63 - blockers.leading_zeros()
    };
    attack ^ RAYS_REF[dir][blocker as usize]
}
const RAYS_REF: &[[u64; 64]; 8] = &RAY_TABLE;

const fn slide(first_dir: usize, sq: u8, occ: u64) -> u64 {
    ray(first_dir, sq, occ)
        | ray(first_dir + 1, sq, occ)
        | ray(first_dir + 2, sq, occ)
        | ray(first_dir + 3, sq, occ)
}

/// Slider attacks looked up by the relevant blockers, gathered with the BMI2 bit-extract
/// instruction. Machines without it use the ray method, which gives the same answers.
#[cfg(all(target_arch = "x86_64", target_feature = "bmi2"))]
mod lookup {
    use super::*;
    use std::sync::LazyLock;

    pub struct Sliders {
        mask: [u64; 64],
        base: [u32; 64],
        table: Vec<u64>,
    }

    fn build(first_dir: usize) -> Sliders {
        let mut s = Sliders { mask: [0; 64], base: [0; 64], table: Vec::new() };
        for sq in 0..64u8 {
            // The last square of a ray never changes the attack set.
            let mut mask = 0;
            for dir in first_dir..first_dir + 4 {
                let full = RAYS[dir][sq as usize];
                if full != 0 {
                    let last = if POSITIVE[dir] { 63 - full.leading_zeros() } else { full.trailing_zeros() };
                    mask |= full & !(1u64 << last);
                }
            }
            s.mask[sq as usize] = mask;
            s.base[sq as usize] = s.table.len() as u32;
            for index in 0..1u64 << mask.count_ones() {
                let occ = unsafe { core::arch::x86_64::_pdep_u64(index, mask) };
                s.table.push(slide(first_dir, sq, occ));
            }
        }
        s
    }

    pub static ROOK: LazyLock<Sliders> = LazyLock::new(|| build(0));
    pub static BISHOP: LazyLock<Sliders> = LazyLock::new(|| build(4));

    #[inline(always)]
    pub fn get(s: &Sliders, sq: u8, occ: u64) -> u64 {
        let sq = (sq & 63) as usize;
        // SAFETY: BMI2 is enabled for this build, and the extract of `mask` is below the
        // number of entries pushed for this square.
        unsafe {
            let i = core::arch::x86_64::_pext_u64(occ, s.mask[sq]) as usize;
            *s.table.get_unchecked(s.base[sq] as usize + i)
        }
    }
}

#[inline(always)]
pub fn bishop_attacks(sq: u8, occ: u64) -> u64 {
    #[cfg(all(target_arch = "x86_64", target_feature = "bmi2"))]
    return lookup::get(&lookup::BISHOP, sq, occ);
    #[cfg(not(all(target_arch = "x86_64", target_feature = "bmi2")))]
    return slide(4, sq, occ);
}
#[inline(always)]
pub fn rook_attacks(sq: u8, occ: u64) -> u64 {
    #[cfg(all(target_arch = "x86_64", target_feature = "bmi2"))]
    return lookup::get(&lookup::ROOK, sq, occ);
    #[cfg(not(all(target_arch = "x86_64", target_feature = "bmi2")))]
    return slide(0, sq, occ);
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

/// Bitboard of `by`-colored pieces attacking `sq` on the live board.
#[inline]
pub fn attackers_to_color(pos: &Position, sq: u8, by: Color, occ: u64) -> u64 {
    attackers_of(&pos.pieces, sq, by, occ)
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
