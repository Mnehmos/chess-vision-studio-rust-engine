//! Evaluation terms learned from the engine's own games.
//!
//! The evaluation is a sum of (middlegame, endgame) pairs tapered by `phase_units`. The terms
//! are listed once, in `trace`; `contribution` adds up their fitted weights and
//! `fit/evalfit` collects the same terms as training rows, so the two cannot disagree.
//! `learned_eval.bin` is written by `fit/evalfit` and is added to the handcrafted score.
use crate::attacks::{bishop_attacks, king_attacks, knight_attacks, rook_attacks};
use crate::{Color, Piece, Position};

const PST: usize = 0; // 6 pieces * 64 squares
const MOBILITY: usize = 384; // 4 pieces * 28 counts
const PASSED: usize = 496; // rank
const PASSED_BLOCKED: usize = 504; // rank
const PASSED_OWN_KING: usize = 512; // distance
const PASSED_ENEMY_KING: usize = 520; // distance
const PAWN_GUARDED: usize = 528; // rank
const PHALANX: usize = 536; // rank
const ISOLATED: usize = 544; // file
const DOUBLED: usize = 552;
const BACKWARD: usize = 553;
const ROOK_OPEN: usize = 554;
const ROOK_SEMI: usize = 555;
const BISHOP_PAIR: usize = 556;
const TEMPO: usize = 557;
const MINOR_GUARDED: usize = 558; // N, B
const THREAT_PAWN: usize = 560; // victim
const THREAT_MINOR: usize = 566; // victim
const THREAT_ROOK: usize = 572; // victim
const HANGING: usize = 578; // victim
const SHELTER: usize = 584; // 3 files * 8 ranks of own pawn (0 = none)
const STORM: usize = 608; // 3 files * 8 ranks of enemy pawn (0 = none)
const KING_ATTACK: usize = 632; // attack units, capped
const ATTACK_CAP: usize = 24;
const SAFE_CHECK: usize = 657; // piece N,B,R,Q
const OUTPOST: usize = 661; // N, B
pub const TERMS: usize = 663;

static RAW: &[u8; TERMS * 4] = include_bytes!("learned_eval.bin");

const fn unpack() -> [[i32; 2]; TERMS] {
    let mut out = [[0; 2]; TERMS];
    let mut i = 0;
    while i < TERMS {
        out[i][0] = i16::from_le_bytes([RAW[i * 4], RAW[i * 4 + 1]]) as i32;
        out[i][1] = i16::from_le_bytes([RAW[i * 4 + 2], RAW[i * 4 + 3]]) as i32;
        i += 1;
    }
    out
}

/// Weights in 1/16 centipawn: [middlegame, endgame].
static WEIGHTS: [[i32; 2]; TERMS] = unpack();

const FILE_A: u64 = 0x0101_0101_0101_0101;
const FILE_H: u64 = FILE_A << 7;

fn file_mask(f: usize) -> u64 {
    FILE_A << f
}

fn beside(bb: u64) -> u64 {
    ((bb & !FILE_A) >> 1) | ((bb & !FILE_H) << 1)
}

fn pawn_reach(c: Color, bb: u64) -> u64 {
    if c == Color::White {
        beside(bb) << 8
    } else {
        beside(bb) >> 8
    }
}

/// Every square ahead of the set, from `c`'s side, on the same files.
fn ahead(c: Color, mut bb: u64) -> u64 {
    if c == Color::White {
        bb <<= 8;
        bb |= bb << 8;
        bb |= bb << 16;
        bb | bb << 32
    } else {
        bb >>= 8;
        bb |= bb >> 8;
        bb |= bb >> 16;
        bb | bb >> 32
    }
}

fn distance(a: usize, b: usize) -> usize {
    ((a % 8).abs_diff(b % 8)).max((a / 8).abs_diff(b / 8))
}

/// Reports each term as (index, sign), sign +1 for White and -1 for Black.
#[inline]
pub fn trace(pos: &Position, mut add: impl FnMut(usize, i32)) {
    let colors = [Color::White, Color::Black];
    let pawns = [pos.pieces[0][0], pos.pieces[1][0]];
    let reach = [pawn_reach(Color::White, pawns[0]), pawn_reach(Color::Black, pawns[1])];
    let kings = [
        pos.king_sq(Color::White) as usize,
        pos.king_sq(Color::Black) as usize,
    ];
    let rel = |c: usize, sq: usize| if c == 0 { sq } else { sq ^ 56 };
    // [side][N, B, R, Q] attacks, and everything each side attacks.
    let mut by = [[0u64; 4]; 2];
    let mut all = [
        reach[0] | king_attacks(kings[0] as u8),
        reach[1] | king_attacks(kings[1] as u8),
    ];
    let mut units = [0usize; 2];

    for c in 0..2 {
        let (us, sign, o) = (colors[c], 1 - 2 * c as i32, c ^ 1);
        let zone = king_attacks(kings[o] as u8) | 1 << kings[o];
        let front_spans = ahead(colors[o], pawns[o]);
        // Squares no enemy pawn can ever attack.
        let holes = !pawn_reach(colors[o], front_spans | pawns[o]);

        let mut bb = pawns[c];
        while bb != 0 {
            let sq = bb.trailing_zeros() as usize;
            bb &= bb - 1;
            let (r, f, bit) = (rel(c, sq) / 8, sq % 8, 1u64 << sq);
            add(PST + rel(c, sq), sign);
            let lane = ahead(us, bit);
            let neighbours = beside(file_mask(f));
            if lane & pawns[c] != 0 {
                add(DOUBLED, sign);
            } else if (lane | beside(lane)) & pawns[o] == 0 {
                add(PASSED + r, sign);
                let stop = if c == 0 { sq + 8 } else { sq - 8 };
                if pos.all & (1 << stop) != 0 {
                    add(PASSED_BLOCKED + r, sign);
                }
                if r >= 3 {
                    add(PASSED_OWN_KING + distance(kings[c], stop), sign);
                    add(PASSED_ENEMY_KING + distance(kings[o], stop), sign);
                }
            }
            if neighbours & pawns[c] == 0 {
                add(ISOLATED + f, sign);
            } else if reach[c] & bit == 0
                && neighbours & pawns[c] & !ahead(us, bit | beside(bit)) == 0
                && lane & reach[o] & ahead_one(us, bit) != 0
            {
                add(BACKWARD, sign);
            }
            if reach[c] & bit != 0 {
                add(PAWN_GUARDED + r, sign);
            }
            if beside(bit) & pawns[c] != 0 {
                add(PHALANX + r, sign);
            }
        }

        let safe = !(pos.occ[c] | reach[o]);
        for (i, p) in [Piece::Knight, Piece::Bishop, Piece::Rook, Piece::Queen]
            .into_iter()
            .enumerate()
        {
            let mut bb = pos.pieces[c][p.index()];
            while bb != 0 {
                let sq = bb.trailing_zeros() as usize;
                bb &= bb - 1;
                let s = sq as u8;
                let att = match p {
                    Piece::Knight => knight_attacks(s),
                    Piece::Bishop => bishop_attacks(s, pos.all),
                    Piece::Rook => rook_attacks(s, pos.all),
                    _ => bishop_attacks(s, pos.all) | rook_attacks(s, pos.all),
                };
                by[c][i] |= att;
                all[c] |= att;
                units[c] += [2, 2, 3, 4][i] * usize::from(att & zone != 0)
                    + (att & zone & !reach[o]).count_ones() as usize;
                add(PST + p.index() * 64 + rel(c, sq), sign);
                add(MOBILITY + i * 28 + (att & safe).count_ones() as usize, sign);
                if i < 2 {
                    if reach[c] & (1 << sq) != 0 {
                        add(MINOR_GUARDED + i, sign);
                        if holes & (1 << sq) != 0 && rel(c, sq) >= 24 {
                            add(OUTPOST + i, sign);
                        }
                    }
                } else if i == 2 {
                    let file = file_mask(sq % 8);
                    if file & pawns[c] == 0 {
                        add(if file & pawns[o] == 0 { ROOK_OPEN } else { ROOK_SEMI }, sign);
                    }
                }
            }
        }
        if pos.pieces[c][Piece::Bishop.index()].count_ones() >= 2 {
            add(BISHOP_PAIR, sign);
        }

        let k = kings[c];
        add(PST + 5 * 64 + rel(c, k), sign);
        let centre = (k % 8).clamp(1, 6);
        for (i, f) in (centre - 1..=centre + 1).enumerate() {
            // Order files from the edge inwards so both wings share weights.
            let i = if centre >= 4 { 2 - i } else { i };
            let front = file_mask(f) & (ahead(us, 1 << (k / 8 * 8 + f)) | 1 << (k / 8 * 8 + f));
            let nearest = |bb: u64| {
                if bb == 0 {
                    0
                } else if c == 0 {
                    bb.trailing_zeros() as usize / 8
                } else {
                    7 - (63 - bb.leading_zeros() as usize) / 8
                }
            };
            add(SHELTER + i * 8 + nearest(front & pawns[c]), sign);
            add(STORM + i * 8 + nearest(front & pawns[o]), sign);
        }
    }

    for c in 0..2 {
        let (sign, o) = (1 - 2 * c as i32, c ^ 1);
        let minor = by[c][0] | by[c][1];
        for v in 0..6 {
            let targets = pos.pieces[o][v];
            for (term, hit) in [
                (THREAT_PAWN, targets & reach[c]),
                (THREAT_MINOR, targets & minor),
                (THREAT_ROOK, targets & by[c][2]),
                (HANGING, targets & all[c] & !all[o]),
            ] {
                // The king is never a threat target; checks are scored below.
                if v < 5 {
                    for _ in 0..hit.count_ones() {
                        add(term + v, sign);
                    }
                }
            }
        }
        let k = kings[o] as u8;
        let (diag, line) = (bishop_attacks(k, pos.all), rook_attacks(k, pos.all));
        let free = !(pos.occ[c] | all[o]);
        for (i, from) in [knight_attacks(k), diag, line, diag | line].into_iter().enumerate() {
            if by[c][i] & from & free != 0 {
                add(SAFE_CHECK + i, sign);
            }
        }
        add(KING_ATTACK + units[c].min(ATTACK_CAP), sign);
    }
    add(TEMPO, if pos.stm == Color::White { 1 } else { -1 });
}

fn ahead_one(c: Color, bb: u64) -> u64 {
    if c == Color::White {
        bb << 8
    } else {
        bb >> 8
    }
}

/// Learned score in centipawns from White's side. `units` is `phase_units`, 0..=24.
pub fn contribution(pos: &Position, units: i32) -> f64 {
    let (mut mg, mut eg) = (0, 0);
    trace(pos, |i, sign| {
        mg += sign * WEIGHTS[i][0];
        eg += sign * WEIGHTS[i][1];
    });
    (mg * units + eg * (24 - units)) as f64 / (24.0 * 16.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapping_the_colours_negates_every_term() {
        for fen in [
            "r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N2N2/PP2BPPP/R1BQ1RK1 w - - 0 1",
            "8/2p2k2/1p1p4/3P1P2/1P2n3/4K3/2P3R1/8 b - - 0 1",
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        ] {
            let pos = Position::from_fen(fen).unwrap();
            let f: Vec<&str> = fen.split(' ').collect();
            let swap = |s: &str| -> String {
                s.chars()
                    .map(|c| if c.is_uppercase() { c.to_ascii_lowercase() } else { c.to_ascii_uppercase() })
                    .collect()
            };
            let board: Vec<String> = f[0].split('/').rev().map(swap).collect();
            let stm = if f[1] == "w" { "b" } else { "w" };
            let castling = if f[2] == "-" { "-".into() } else { swap(f[2]) };
            let other = Position::from_fen(&format!("{} {stm} {castling} - 0 1", board.join("/"))).unwrap();
            let sums = |p: &Position| {
                let mut s = vec![0; TERMS];
                trace(p, |i, sign| s[i] += sign);
                s
            };
            let negated: Vec<i32> = sums(&other).iter().map(|x| -x).collect();
            assert_eq!(sums(&pos), negated, "{fen}");
        }
    }
}
