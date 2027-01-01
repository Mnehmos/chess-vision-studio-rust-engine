//! Squares, lines and attacks. Square 0 is a1, 7 is h1 and 63 is h8.

#[derive(Clone, Copy)]
pub struct Line {
    pub lower: u64,
    pub upper: u64,
}

const fn step(sq: usize, df: i32, dr: i32) -> u64 {
    let f = (sq % 8) as i32 + df;
    let r = (sq / 8) as i32 + dr;
    if f < 0 || f > 7 || r < 0 || r > 7 { 0 } else { 1u64 << ((r * 8 + f) as u32) }
}

const fn ray(sq: usize, df: i32, dr: i32) -> u64 {
    let mut out = 0u64;
    let mut n = 1;
    while n < 8 {
        out |= step(sq, df * n, dr * n);
        n += 1;
    }
    out
}

const fn lines(df: i32, dr: i32) -> [Line; 64] {
    let mut out = [Line { lower: 0, upper: 0 }; 64];
    let mut sq = 0;
    while sq < 64 {
        out[sq] = Line { lower: ray(sq, -df, -dr), upper: ray(sq, df, dr) };
        sq += 1;
    }
    out
}

const fn leaper(jumps: [(i32, i32); 8]) -> [u64; 64] {
    let mut out = [0u64; 64];
    let mut sq = 0;
    while sq < 64 {
        let mut i = 0;
        while i < 8 {
            out[sq] |= step(sq, jumps[i].0, jumps[i].1);
            i += 1;
        }
        sq += 1;
    }
    out
}

const fn pawns(dr: i32) -> [u64; 64] {
    let mut out = [0u64; 64];
    let mut sq = 0;
    while sq < 64 {
        out[sq] = step(sq, -1, dr) | step(sq, 1, dr);
        sq += 1;
    }
    out
}

static FILES: [Line; 64] = lines(0, 1);
static RANKS: [Line; 64] = lines(1, 0);
static RISING: [Line; 64] = lines(1, 1);
static FALLING: [Line; 64] = lines(-1, 1);
static KNIGHT: [u64; 64] =
    leaper([(1, 2), (2, 1), (2, -1), (1, -2), (-1, -2), (-2, -1), (-2, 1), (-1, 2)]);
static KING: [u64; 64] =
    leaper([(0, 1), (1, 1), (1, 0), (1, -1), (0, -1), (-1, -1), (-1, 0), (-1, 1)]);
static WHITE_PAWN: [u64; 64] = pawns(1);
static BLACK_PAWN: [u64; 64] = pawns(-1);

pub const FILE_A: u64 = 0x0101_0101_0101_0101;
pub const FILE_H: u64 = 0x8080_8080_8080_8080;

pub fn lsb(b: u64) -> usize {
    b.trailing_zeros() as usize
}

/// From the nearest blocker below through the nearest one above, both included.
fn slide(line: Line, occupied: u64) -> u64 {
    let low = line.lower & occupied;
    let high = line.upper & occupied;
    let below = u64::MAX << (63 - (low | 1).leading_zeros());
    let above = high & high.wrapping_neg();
    below.wrapping_add(above.wrapping_mul(2)) & (line.lower | line.upper)
}

pub fn bishop(sq: usize, occupied: u64) -> u64 {
    slide(RISING[sq], occupied) | slide(FALLING[sq], occupied)
}

pub fn rook(sq: usize, occupied: u64) -> u64 {
    slide(FILES[sq], occupied) | slide(RANKS[sq], occupied)
}

pub fn knight(sq: usize) -> u64 {
    KNIGHT[sq]
}

pub fn king(sq: usize) -> u64 {
    KING[sq]
}

pub fn pawn(side: usize, sq: usize) -> u64 {
    if side == 0 { WHITE_PAWN[sq] } else { BLACK_PAWN[sq] }
}

/// All squares that the pawns of a side attack.
pub fn pawn_attacks(side: usize, pawns: u64) -> u64 {
    if side == 0 {
        ((pawns & !FILE_A) << 7) | ((pawns & !FILE_H) << 9)
    } else {
        ((pawns & !FILE_A) >> 9) | ((pawns & !FILE_H) >> 7)
    }
}
