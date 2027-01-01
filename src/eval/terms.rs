//! The handcrafted evaluation of the no-net engine.
//!
//! The score is a sum of (middlegame, endgame) weights, blended by the material left. Every
//! term is reported once, by `trace`. `Evaluator` adds up the weights of the reported terms and
//! `fit/evalfit` collects the same reports as training rows, so the two cannot disagree.
//! `terms.bin` holds the weights and is written by `fit/evalfit`.
use super::phase_units;
use crate::attacks::{bishop_attacks, king_attacks, knight_attacks, rook_attacks};
use crate::{Color, Position};

macro_rules! layout {
    ($($name:ident: $size:expr),* $(,)?) => { layout!(@ 0; $($name: $size,)*); };
    (@ $at:expr; $name:ident: $size:expr, $($rest:tt)*) => {
        const $name: usize = $at;
        layout!(@ $at + $size; $($rest)*);
    };
    (@ $at:expr;) => { pub const TERMS: usize = $at; };
}

// Ranks and squares are seen from the side that owns the term. "Mirrored" boards are flipped
// left to right so that the king in question stands on files e to h.
layout! {
    MATERIAL: 5,
    OWN_PST: 6 * 64,       // mirrored by the own king
    ENEMY_PST: 5 * 64,     // mirrored by the enemy king
    MOBILITY: 4 * 28,
    // Pawns
    PASSED: 8,             // rank
    CANDIDATE: 8,          // rank
    PASSED_OWN_KING: 4 * 8,   // rank 4 to 7, distance
    PASSED_ENEMY_KING: 4 * 8,
    PAWN_GUARDED: 8,       // rank
    PHALANX: 8,            // rank
    ISOLATED: 2 * 4,       // enemy pawn ahead on the file or not, file from the edge
    DOUBLED: 2,            // by isolation
    BACKWARD: 2,           // enemy pawn ahead on the file or not
    ISLANDS: 1,
    // Passed pawns and pieces
    PASSED_STOP_BLOCKED: 8,   // rank, enemy piece in front
    PASSED_STOP_OWN: 8,
    PASSED_STOP_HIT: 8,    // the square in front is attacked and not defended
    PASSED_PATH_FREE: 8,   // no square on the way is attacked or occupied
    PASSED_ROOK_BEHIND: 2, // own, enemy
    PASSED_NO_PIECES: 8,   // the opponent has only pawns
    // Pieces
    ROOK_OPEN: 1,
    ROOK_SEMI: 1,
    ROOK_SEVENTH: 1,
    ROOK_ON_QUEEN_FILE: 1,
    ROOK_SHUT_IN: 1,
    BISHOP_PAIR: 9,        // by own pawns
    BISHOP_PAWNS: 9,       // own pawns on the bishop's color
    BISHOP_FIXED_PAWNS: 7, // blocked own pawns on its color
    LONG_DIAGONAL: 1,
    MINOR_GUARDED: 2,
    MINOR_BEHIND_PAWN: 2,
    OUTPOST: 2 * 2,        // piece, guarded by a pawn or not
    OUTPOST_REACH: 1,
    KING_DISTANCE: 4 * 8,  // piece, distance to the enemy king
    OWN_KING_DISTANCE: 2 * 8, // minor piece, distance to the own king
    // Threats, by victim
    THREAT_PAWN: 5,
    THREAT_MINOR: 2 * 5,   // victim defended or not
    THREAT_ROOK: 2 * 5,
    THREAT_KING: 2,
    HANGING: 5,
    PUSH_THREAT: 1,
    RESTRICTED: 1,
    QUEEN_CHASE: 3,        // safe square from which N, B, R attacks the queen
    SPACE: 1,
    // Kings
    SHELTER: 4 * 8,        // file from the edge, rank of own pawn (0 = none)
    STORM: 2 * 4 * 8,      // blocked by an own pawn or not, file, rank of enemy pawn
    KING_FILE: 3,          // own pawn missing, both missing; king's own file
    DANGER: 2 * 6,         // attacker has a queen or not; pieces of a line through the units
    DANGER_WEAK: 1,
    SAFE_CHECK: 4,
    UNSAFE_CHECK: 1,
    FLANK: 2,              // attacks and defences in the king's part of the board
    KING_PAWN_DISTANCE: 8,
    // Balance of material: own counts multiplied, and own against enemy counts
    PAIRS: 15,
    VERSUS: 10,
    TEMPO: 1,
    // Pawn pairs, by the first pawn's mirrored square
    PAWN_BESIDE: 64 * 5,   // own pawn one file towards h: rank difference -2 to 2
    PAWN_FACING: 64 * 6,   // enemy pawn 1 to 3 ranks ahead: same file, next file
    CONNECTED_PASSED: 8,   // rank
    ATTACKERS: 16,         // which piece types reach the king's zone
    THREAT_QUEEN: 2 * 5,
    ON_MOVE_HANGING: 5,    // the attacker is to move
    ON_MOVE_PAWN: 5,
    ON_MOVE_CHECK: 1,
    PINNED: 4,             // to its king, by piece
    // Corrections to the piece-square boards by the zone of the king they are mirrored by
    OWN_ZONE: 4 * 5 * 64,
    ENEMY_ZONE: 4 * 5 * 64,
}

/// Corners of the lines through the king-danger units.
const DANGER_KNOTS: [i32; 6] = [0, 6, 12, 18, 26, 36];

static RAW: &[u8] = include_bytes!("terms.bin");
/// The same terms fitted once more with the small net's output added.
static NET_RAW: &[u8] = include_bytes!("terms-net.bin");

/// Weights in 1/16 centipawn: endgame in the high half, middlegame in the low half.
/// Without the small net, and with it.
static WEIGHTS: [[i64; TERMS]; 2] = [unpack(RAW), unpack(NET_RAW)];

const fn unpack(raw: &[u8]) -> [i64; TERMS] {
    assert!(raw.len() == TERMS * 4);
    let mut out = [0; TERMS];
    let mut i = 0;
    while i < TERMS {
        let mg = i16::from_le_bytes([raw[i * 4], raw[i * 4 + 1]]) as i64;
        let eg = i16::from_le_bytes([raw[i * 4 + 2], raw[i * 4 + 3]]) as i64;
        out[i] = (eg << 32) + mg;
        i += 1;
    }
    out
}

/// The two zone tables with the plain boards already added.
static BOARDS: [[i64; 2 * 4 * 320]; 2] = [boards(&WEIGHTS[0]), boards(&WEIGHTS[1])];

const fn boards(weights: &[i64; TERMS]) -> [i64; 2 * 4 * 320] {
    let mut out = [0; 2 * 4 * 320];
    let mut i = 0;
    while i < 4 * 320 {
        out[i] = weights[OWN_ZONE + i] + weights[OWN_PST + i % 320];
        out[4 * 320 + i] = weights[ENEMY_ZONE + i] + weights[ENEMY_PST + i % 320];
        i += 1;
    }
    out
}

const FILE_A: u64 = 0x0101_0101_0101_0101;
const FILE_H: u64 = FILE_A << 7;
const RANK_1: u64 = 0xFF;
const LIGHT: u64 = 0x55AA_55AA_55AA_55AA;
const CENTRE_FILES: u64 = FILE_A << 2 | FILE_A << 3 | FILE_A << 4 | FILE_A << 5;

#[inline(always)]
fn beside(bb: u64) -> u64 {
    ((bb & !FILE_A) >> 1) | ((bb & !FILE_H) << 1)
}

#[inline(always)]
fn forward(c: usize, bb: u64) -> u64 {
    if c == 0 {
        bb << 8
    } else {
        bb >> 8
    }
}

#[inline(always)]
fn pawn_reach(c: usize, bb: u64) -> u64 {
    forward(c, beside(bb))
}

/// Every square ahead of the set, from side `c`, on the same files.
#[inline(always)]
fn ahead(c: usize, bb: u64) -> u64 {
    let mut x = forward(c, bb);
    if c == 0 {
        x |= x << 8;
        x |= x << 16;
        x | x << 32
    } else {
        x |= x >> 8;
        x |= x >> 16;
        x | x >> 32
    }
}

#[inline(always)]
fn distance(a: usize, b: usize) -> usize {
    ((a % 8).abs_diff(b % 8)).max((a / 8).abs_diff(b / 8))
}

#[inline(always)]
fn edge(file: usize) -> usize {
    file.min(7 - file)
}

/// Ranks 0 to `r` as seen by side `c`.
#[inline(always)]
fn ranks_up_to(c: usize, r: usize) -> u64 {
    let white = if r >= 7 { !0 } else { (1u64 << (8 * (r + 1))) - 1 };
    if c == 0 {
        white
    } else {
        white.swap_bytes()
    }
}

#[inline(always)]
fn squares(mut bb: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        (bb != 0).then(|| {
            let sq = bb.trailing_zeros() as usize;
            bb &= bb - 1;
            sq
        })
    })
}

/// Receives (term, count), counts being positive for White.
pub trait Sink {
    fn add(&mut self, term: usize, count: i32);

    /// A piece-square term and its correction for the king's zone.
    #[inline(always)]
    fn add_pair(&mut self, term: usize, zoned: usize, count: i32) {
        self.add(term, count);
        self.add(zoned, count);
    }
}

/// Terms that depend only on the pawns and the two kings.
/// Returns each side's passed pawns.
fn trace_pawns(pos: &Position, out: &mut impl Sink) -> [u64; 2] {
    let pawns = [pos.pieces[0][0], pos.pieces[1][0]];
    let reach = [pawn_reach(0, pawns[0]), pawn_reach(1, pawns[1])];
    let kings = [pos.king_sq(Color::White) as usize, pos.king_sq(Color::Black) as usize];
    let zones = [king_zone(kings[0]), king_zone(kings[1] ^ 56)];
    let mut passed = [0; 2];
    for c in 0..2 {
        let (o, sign, flip) = (c ^ 1, 1 - 2 * c as i32, 56 * c);
        let (own_mirror, enemy_mirror) = (mirror(kings[c]), mirror(kings[o]));
        let k = kings[c];
        out.add(OWN_PST + 5 * 64 + (k ^ flip ^ own_mirror), sign);

        let mut files = 0u8;
        for sq in squares(pawns[c]) {
            let bit = 1u64 << sq;
            let (r, f) = ((sq ^ flip) / 8, sq % 8);
            files |= 1 << f;
            let (near, far) = ((sq ^ flip ^ own_mirror), (sq ^ flip ^ enemy_mirror));
            out.add_pair(OWN_PST + near, OWN_ZONE + zones[c] * 320 + near, sign);
            out.add_pair(ENEMY_PST + far, ENEMY_ZONE + zones[o] * 320 + far, sign);
            let seen = sq ^ flip ^ own_mirror;
            let (sf, sr) = ((seen % 8) as i32, (seen / 8) as i32);
            if sf < 7 {
                for d in -2..=2i32 {
                    let rank = sr + d;
                    if (1..7).contains(&rank) {
                        let other = (rank * 8 + sf + 1) as usize ^ flip ^ own_mirror;
                        if pawns[c] >> other & 1 != 0 {
                            out.add(PAWN_BESIDE + seen * 5 + (d + 2) as usize, sign);
                        }
                    }
                }
            }
            let mut front = bit;
            for d in 0..3 {
                front = forward(c, front);
                if front & pawns[o] != 0 {
                    out.add(PAWN_FACING + seen * 6 + d, sign);
                }
                let next = (beside(front) & pawns[o]).count_ones();
                if next != 0 {
                    out.add(PAWN_FACING + seen * 6 + 3 + d, sign * next as i32);
                }
            }
            let lane = ahead(c, bit);
            let sides = beside(FILE_A << f);
            let opposed = usize::from(lane & pawns[o] != 0);
            let isolated = sides & pawns[c] == 0;
            if lane & pawns[c] != 0 {
                out.add(DOUBLED + usize::from(isolated), sign);
            } else if opposed == 0 {
                let guards = beside(lane) & pawns[o];
                if guards == 0 {
                    passed[c] |= bit;
                    out.add(PASSED + r, sign);
                    if r >= 3 {
                        let stop = if c == 0 { sq + 8 } else { sq - 8 };
                        out.add(PASSED_OWN_KING + (r - 3) * 8 + distance(k, stop), sign);
                        out.add(PASSED_ENEMY_KING + (r - 3) * 8 + distance(kings[o], stop), sign);
                    }
                } else {
                    let helpers = sides & pawns[c] & !beside(lane);
                    if helpers.count_ones() >= guards.count_ones() {
                        out.add(CANDIDATE + r, sign);
                    }
                }
            }
            if isolated {
                out.add(ISOLATED + opposed * 4 + edge(f), sign);
            } else if reach[c] & bit == 0
                && sides & pawns[c] & !beside(lane) == 0
                && forward(c, bit) & (reach[o] | pawns[o]) != 0
            {
                out.add(BACKWARD + opposed, sign);
            }
            if reach[c] & bit != 0 {
                out.add(PAWN_GUARDED + r, sign);
            }
            if beside(bit) & pawns[c] != 0 {
                out.add(PHALANX + r, sign);
            }
        }
        for sq in squares(passed[c] & beside(passed[c] | forward(c, passed[c]))) {
            out.add(CONNECTED_PASSED + (sq ^ flip) / 8, sign);
        }
        out.add(ISLANDS, sign * (files & !(files << 1)).count_ones() as i32);

        let centre = (k % 8).clamp(1, 6);
        let from = 1u64 << (k ^ (k % 8));
        for f in centre - 1..=centre + 1 {
            let here = from << f;
            let front = ahead(c, here) | here;
            let nearest = |bb: u64| {
                if bb == 0 {
                    0
                } else if c == 0 {
                    bb.trailing_zeros() as usize / 8
                } else {
                    7 - (63 - bb.leading_zeros() as usize) / 8
                }
            };
            let (mine, theirs) = (nearest(front & pawns[c]), nearest(front & pawns[o]));
            let blocked = usize::from(mine != 0 && theirs == mine + 1);
            out.add(SHELTER + edge(f) * 8 + mine, sign);
            out.add(STORM + (blocked * 4 + edge(f)) * 8 + theirs, sign);
        }
        let file = FILE_A << (k % 8);
        if file & pawns[c] == 0 {
            out.add(KING_FILE + usize::from(file & pawns[o] == 0), sign);
        }
        if (pawns[0] | pawns[1]) & flank(k % 8) == 0 {
            out.add(KING_FILE + 2, sign);
        }
        let near = squares(pawns[0] | pawns[1]).map(|sq| distance(sq, k)).min().unwrap_or(0);
        out.add(KING_PAWN_DISTANCE + near, sign);
    }
    passed
}

/// Corner, centre of the back rank, second rank, or further out; ranks as seen by the king.
#[inline(always)]
fn king_zone(king: usize) -> usize {
    match (king / 8, edge(king % 8)) {
        (0, 0..=1) => 0,
        (0, _) => 1,
        (1, _) => 2,
        _ => 3,
    }
}

#[inline(always)]
fn mirror(king: usize) -> usize {
    if king % 8 < 4 {
        7
    } else {
        0
    }
}

#[inline(always)]
fn flank(file: usize) -> u64 {
    match file {
        0..=2 => FILE_A * 0x0F,
        3..=4 => CENTRE_FILES,
        _ => FILE_A * 0xF0,
    }
}

/// Terms that depend only on how many pieces of each kind there are.
fn trace_material(pos: &Position, out: &mut impl Sink) {
    let n = |c: usize, t: usize| pos.pieces[c][t].count_ones() as i32;
    for c in 0..2 {
        let (o, sign) = (c ^ 1, 1 - 2 * c as i32);
        let (mut pair, mut versus) = (PAIRS, VERSUS);
        for i in 0..5 {
            out.add(MATERIAL + i, sign * n(c, i));
            for j in 0..=i {
                let x = if i == j { n(c, i) * (n(c, i) - 1) / 2 } else { n(c, i) * n(c, j) };
                out.add(pair, sign * x);
                pair += 1;
            }
            for j in 0..i {
                out.add(versus, sign * n(c, i) * n(o, j));
                versus += 1;
            }
        }
    }
}

/// Terms that need the pieces. Returns every square each side attacks.
fn trace_pieces(pos: &Position, passed: [u64; 2], out: &mut impl Sink) -> [u64; 2] {
    let p = &pos.pieces;
    let pawns = [p[0][0], p[1][0]];
    let reach = [pawn_reach(0, pawns[0]), pawn_reach(1, pawns[1])];
    let kings = [pos.king_sq(Color::White) as usize, pos.king_sq(Color::Black) as usize];
    let zones = [king_zone(kings[0]), king_zone(kings[1] ^ 56)];
    let rings = [king_attacks(kings[0] as u8), king_attacks(kings[1] as u8)];
    // Squares attacked: by each piece type, by anything, and at least twice.
    let mut by = [[0u64; 6]; 2];
    let mut all = [0u64; 2];
    let mut twice = [0u64; 2];
    let mut units = [0i32; 2];
    let mut attackers = [0usize; 2];
    for c in 0..2 {
        by[c][0] = reach[c];
        by[c][5] = rings[c];
        all[c] = reach[c] | rings[c];
        let (left, right) = (forward(c, (pawns[c] & !FILE_A) >> 1), forward(c, (pawns[c] & !FILE_H) << 1));
        twice[c] = left & right | reach[c] & rings[c];
    }

    for c in 0..2 {
        let (o, sign, flip) = (c ^ 1, 1 - 2 * c as i32, 56 * c);
        let (own_mirror, enemy_mirror) = (mirror(kings[c]), mirror(kings[o]));
        let zone = rings[o] | 1 << kings[o];
        let stuck = pawns[c] & (forward(o, pos.all) | ranks_up_to(c, 2));
        let area = !(reach[o] | stuck | p[c][5] | p[c][4]);
        // Squares no enemy pawn can ever attack.
        let holes = !pawn_reach(o, ahead(o, pawns[o]) | pawns[o]);
        let outposts = holes & !ranks_up_to(c, 2) & ranks_up_to(c, 5);

        for t in 1..5 {
            for sq in squares(p[c][t]) {
                let (s, bit) = (sq as u8, 1u64 << sq);
                // Sliders look through their own partners.
                let att = match t {
                    1 => knight_attacks(s),
                    2 => bishop_attacks(s, pos.all ^ p[c][4]),
                    3 => rook_attacks(s, pos.all ^ p[c][4] ^ p[c][3]),
                    _ => bishop_attacks(s, pos.all) | rook_attacks(s, pos.all),
                };
                by[c][t] |= att;
                twice[c] |= all[c] & att;
                all[c] |= att;
                let hits = (att & zone & !reach[o]).count_ones() as i32;
                if hits != 0 {
                    units[c] += hits + [0, 2, 2, 3, 4][t];
                    attackers[c] |= 1 << (t - 1);
                }
                let moves = (att & area).count_ones() as usize;
                let (near, far) = (t * 64 + (sq ^ flip ^ own_mirror), t * 64 + (sq ^ flip ^ enemy_mirror));
                out.add_pair(OWN_PST + near, OWN_ZONE + zones[c] * 320 + near, sign);
                out.add_pair(ENEMY_PST + far, ENEMY_ZONE + zones[o] * 320 + far, sign);
                out.add(MOBILITY + (t - 1) * 28 + moves, sign);
                out.add(KING_DISTANCE + (t - 1) * 8 + distance(sq, kings[o]), sign);
                match t {
                    1 | 2 => {
                        out.add(OWN_KING_DISTANCE + (t - 1) * 8 + distance(sq, kings[c]), sign);
                        if reach[c] & bit != 0 {
                            out.add(MINOR_GUARDED + t - 1, sign);
                        }
                        if forward(c, bit) & pawns[c] != 0 {
                            out.add(MINOR_BEHIND_PAWN + t - 1, sign);
                        }
                        if outposts & bit != 0 {
                            out.add(OUTPOST + (t - 1) * 2 + usize::from(reach[c] & bit != 0), sign);
                        } else if t == 1 && att & outposts & reach[c] & !pos.occ[c] != 0 {
                            out.add(OUTPOST_REACH, sign);
                        }
                        if t == 2 {
                            let color = if LIGHT & bit != 0 { LIGHT } else { !LIGHT };
                            let same = pawns[c] & color;
                            out.add(BISHOP_PAWNS + same.count_ones() as usize, sign);
                            let fixed = same & forward(o, pos.all) & CENTRE_FILES;
                            out.add(BISHOP_FIXED_PAWNS + fixed.count_ones() as usize, sign);
                            const CENTRE: u64 = 0x18_1800_0000;
                            if (bishop_attacks(s, pawns[0] | pawns[1]) & CENTRE).count_ones() >= 2 {
                                out.add(LONG_DIAGONAL, sign);
                            }
                        }
                    }
                    3 => {
                        let file = FILE_A << (sq % 8);
                        if file & pawns[c] == 0 {
                            out.add(if file & pawns[o] == 0 { ROOK_OPEN } else { ROOK_SEMI }, sign);
                        } else if moves <= 3 && (kings[c] % 8 < 4) == (sq % 8 < kings[c] % 8) {
                            out.add(ROOK_SHUT_IN, sign);
                        }
                        if file & (p[0][4] | p[1][4]) != 0 {
                            out.add(ROOK_ON_QUEEN_FILE, sign);
                        }
                        if (sq ^ flip) / 8 == 6 && (kings[o] ^ flip) / 8 >= 6 {
                            out.add(ROOK_SEVENTH, sign);
                        }
                    }
                    _ => {}
                }
            }
        }
        if p[c][2] & LIGHT != 0 && p[c][2] & !LIGHT != 0 {
            out.add(BISHOP_PAIR + pawns[c].count_ones() as usize, sign);
        }
    }

    for c in 0..2 {
        let (o, sign, flip) = (c ^ 1, 1 - 2 * c as i32, 56 * c);
        // Squares where the enemy holds firm: guarded by a pawn, or by two against one.
        let firm = reach[o] | twice[o] & !twice[c];
        let minor = by[c][1] | by[c][2];
        let on_move = pos.stm.index() == c;
        for v in 0..5 {
            let targets = p[o][v];
            let mut hit = |term: usize, set: u64| {
                if set != 0 {
                    out.add(term, sign * set.count_ones() as i32);
                }
            };
            if v > 0 {
                hit(THREAT_PAWN + v, targets & reach[c]);
            }
            for d in 0..2 {
                let held = if d == 1 { firm } else { !firm };
                hit(THREAT_MINOR + d * 5 + v, targets & minor & held);
                hit(THREAT_ROOK + d * 5 + v, targets & by[c][3] & held);
                hit(THREAT_QUEEN + d * 5 + v, targets & by[c][4] & held);
            }
            hit(HANGING + v, targets & all[c] & !all[o]);
            if on_move {
                hit(ON_MOVE_HANGING + v, targets & all[c] & !all[o]);
                if v > 0 {
                    hit(ON_MOVE_PAWN + v, targets & reach[c]);
                }
            }
        }
        let loose = pos.occ[o] & rings[c] & !firm;
        if loose != 0 {
            out.add(THREAT_KING + usize::from(loose & (loose - 1) != 0), sign);
        }
        // Pawn pushes that would attack a piece from a square that is not simply lost.
        let mut push = forward(c, pawns[c]) & !pos.all;
        push |= forward(c, push & forward(c, forward(c, if c == 0 { RANK_1 } else { RANK_1 << 56 })))
            & !pos.all;
        push &= !reach[o] & (all[c] | !all[o]);
        let chased = pawn_reach(c, push) & (pos.occ[o] ^ pawns[o]);
        if chased != 0 {
            out.add(PUSH_THREAT, sign * chased.count_ones() as i32);
        }
        out.add(RESTRICTED, sign * (all[o] & !firm & all[c]).count_ones() as i32);
        if p[o][4] != 0 {
            let q = p[o][4].trailing_zeros() as u8;
            let free = !(pos.occ[c] | reach[o]) & !firm;
            let (diag, line) = (bishop_attacks(q, pos.all), rook_attacks(q, pos.all));
            for (i, hit) in [
                by[c][1] & knight_attacks(q) & free,
                by[c][2] & diag & free & twice[c],
                by[c][3] & line & free & twice[c],
            ]
            .into_iter()
            .enumerate()
            {
                if hit != 0 {
                    out.add(QUEEN_CHASE + i, sign * hit.count_ones() as i32);
                }
            }
        }
        // Room behind the own pawns in the centre, worth more with more pieces to use it.
        let home = ranks_up_to(c, 3) & !RANK_1 & !(RANK_1 << 56) & CENTRE_FILES;
        let room = (home & !pawns[c] & !reach[o]).count_ones() as i32;
        let army = (pos.occ[c] ^ pawns[c]).count_ones() as i32;
        out.add(SPACE, sign * (room * (army - 2).max(0) / 4));

        // King danger, from the attacker's side.
        let k = kings[o] as u8;
        let zone = rings[o] | 1 << k;
        let soft = zone & all[c] & !twice[o] & (!all[o] | by[o][5] | by[o][4]);
        let through = pos.all ^ p[o][4];
        let (diag, line) = (bishop_attacks(k, through), rook_attacks(k, through));
        let safe = !pos.occ[c] & (!all[o] | soft & twice[c]);
        let mut danger = units[c] + 2 * soft.count_ones() as i32;
        let mut rough = 0;
        for (i, lines) in [knight_attacks(k), diag, line, diag | line].into_iter().enumerate() {
            let checks = by[c][i + 1] & lines & !pos.occ[c];
            if checks & safe != 0 {
                out.add(SAFE_CHECK + i, sign);
                danger += [5, 3, 6, 5][i];
                if on_move {
                    out.add(ON_MOVE_CHECK, sign);
                }
            } else if checks != 0 {
                rough += 1;
            }
        }
        if rough != 0 {
            out.add(UNSAFE_CHECK, sign * rough);
        }
        if soft != 0 {
            out.add(DANGER_WEAK, sign * soft.count_ones() as i32);
        }
        out.add(ATTACKERS + attackers[c], sign);
        let armed = usize::from(p[c][4] != 0);
        // Enemy pieces that shield their king from a line piece of ours.
        let (diag, line) = (p[c][2] | p[c][4], p[c][3] | p[c][4]);
        let snipers = bishop_attacks(k, pos.occ[c]) & diag | rook_attacks(k, pos.occ[c]) & line;
        for s in squares(snipers) {
            let between = crate::attacks::between_mask(k, s as u8) & pos.all;
            if between.count_ones() == 1 {
                for t in 1..5 {
                    if between & p[o][t] != 0 {
                        out.add(PINNED + t - 1, sign);
                    }
                }
            }
        }
        for (i, knot) in DANGER_KNOTS.into_iter().enumerate() {
            if danger > knot {
                out.add(DANGER + armed * 6 + i, sign * (danger - knot).min(60));
            }
        }
        let camp = flank(k as usize % 8) & ranks_up_to(o, 4);
        out.add(FLANK, sign * ((all[c] & camp).count_ones() + (twice[c] & camp).count_ones()) as i32);
        out.add(FLANK + 1, sign * (all[o] & camp).count_ones() as i32);

        for sq in squares(passed[c]) {
            let r = (sq ^ flip) / 8;
            let bit = 1u64 << sq;
            let stop = forward(c, bit);
            if stop & pos.occ[o] != 0 {
                out.add(PASSED_STOP_BLOCKED + r, sign);
            } else if stop & pos.occ[c] != 0 {
                out.add(PASSED_STOP_OWN + r, sign);
            }
            if stop & all[o] & !all[c] != 0 {
                out.add(PASSED_STOP_HIT + r, sign);
            }
            let path = ahead(c, bit);
            if path & (pos.all | all[o]) == 0 {
                out.add(PASSED_PATH_FREE + r, sign);
            }
            let behind = rook_attacks(sq as u8, pos.all) & ahead(o, bit);
            if behind & p[c][3] != 0 {
                out.add(PASSED_ROOK_BEHIND, sign);
            } else if behind & p[o][3] != 0 {
                out.add(PASSED_ROOK_BEHIND + 1, sign);
            }
            if pos.occ[o] == pawns[o] | p[o][5] {
                out.add(PASSED_NO_PIECES + r, sign);
            }
        }
    }
    out.add(TEMPO, if pos.stm == Color::White { 1 } else { -1 });
    all
}

/// Every square each side attacks. Line pieces look through their own partners.
#[inline]
pub fn reach(pos: &Position) -> [u64; 2] {
    [0, 1].map(|c| {
        let p = &pos.pieces[c];
        let mut all = pawn_reach(c, p[0]) | king_attacks(p[5].trailing_zeros() as u8);
        for sq in squares(p[1]) {
            all |= knight_attacks(sq as u8);
        }
        for sq in squares(p[2]) {
            all |= bishop_attacks(sq as u8, pos.all ^ p[4]);
        }
        for sq in squares(p[3]) {
            all |= rook_attacks(sq as u8, pos.all ^ p[4] ^ p[3]);
        }
        for sq in squares(p[4]) {
            all |= bishop_attacks(sq as u8, pos.all) | rook_attacks(sq as u8, pos.all);
        }
        all
    })
}

/// Every term of the position.
pub fn trace(pos: &Position, out: &mut impl Sink) {
    trace_material(pos, out);
    let passed = trace_pawns(pos, out);
    trace_pieces(pos, passed, out);
}

/// How much of the endgame score counts, out of 64, when the side ahead has trouble winning.
pub fn endgame_scale(pos: &Position, white_ahead: bool) -> i32 {
    let p = &pos.pieces;
    let s = usize::from(!white_ahead);
    let value = |c: usize| {
        (1..5).map(|t| p[c][t].count_ones() as i32 * [0, 3, 3, 5, 9][t]).sum::<i32>()
    };
    let (mine, theirs) = (value(s), value(s ^ 1));
    let pawns = p[s][0].count_ones() as i32;
    if pawns == 0 && mine - theirs <= 3 {
        return if mine <= 3 { 0 } else { 14 };
    }
    let bishops = [p[0][2], p[1][2]];
    let opposite = bishops[0].count_ones() == 1
        && bishops[1].count_ones() == 1
        && (bishops[0] & LIGHT != 0) != (bishops[1] & LIGHT != 0);
    if opposite {
        return if mine == 3 && theirs == 3 { 32 } else { (44 + 3 * pawns).min(64) };
    }
    (48 + 5 * pawns).min(64)
}

struct Sum<const NET: usize>(i64);

impl<const NET: usize> Sink for Sum<NET> {
    #[inline(always)]
    fn add(&mut self, term: usize, count: i32) {
        debug_assert!(term < TERMS);
        self.0 += WEIGHTS[NET][term] * count as i64;
    }

    #[inline(always)]
    fn add_pair(&mut self, _: usize, zoned: usize, count: i32) {
        self.0 += BOARDS[NET][zoned - OWN_ZONE] * count as i64;
    }
}

#[derive(Clone, Copy, Default)]
struct Remembered {
    key: u64,
    sum: i64,
    passed: [u64; 2],
}

const PAWN_CACHE: usize = 1 << 14;
const MATERIAL_CACHE: usize = 1 << 12;

/// Scores positions, remembering the pawn and material terms of recent ones.
pub struct Evaluator {
    pawns: Vec<Remembered>,
    /// (piece counts, sum)
    material: Vec<(u64, i64)>,
    /// Every square each side attacks in the last position scored.
    pub reach: [u64; 2],
}

impl Default for Evaluator {
    fn default() -> Self {
        Evaluator {
            pawns: vec![Remembered::default(); PAWN_CACHE],
            material: vec![(0, 0); MATERIAL_CACHE],
            reach: [0; 2],
        }
    }
}

impl Evaluator {
    /// Centipawns from White's side.
    pub fn white(&mut self, pos: &Position) -> i32 {
        self.score::<0>(pos)
    }

    /// The same with the weights that go with the small net. One evaluator must only ever be
    /// used for this or for `white`, because it remembers sums.
    pub fn white_for_net(&mut self, pos: &Position) -> i32 {
        self.score::<1>(pos)
    }

    #[inline(always)]
    fn score<const NET: usize>(&mut self, pos: &Position) -> i32 {
        let kings = pos.king_sq(Color::White) as u64 * 64 + pos.king_sq(Color::Black) as u64 + 1;
        let key = pos.pawn_key ^ kings.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let slot = &mut self.pawns[(key >> 32) as usize & (PAWN_CACHE - 1)];
        if slot.key != key {
            let mut sum = Sum::<NET>(0);
            let passed = trace_pawns(pos, &mut sum);
            *slot = Remembered { key, sum: sum.0, passed };
        }
        // Four bits a count; the marker bit keeps bare kings apart from an empty slot.
        let counts = pos.pieces.iter().flat_map(|side| &side[..5]);
        let counts = counts.fold(1u64, |a, bb| a << 4 | bb.count_ones() as u64);
        let at = counts.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 52;
        let known = &mut self.material[at as usize & (MATERIAL_CACHE - 1)];
        if known.0 != counts {
            let mut sum = Sum::<NET>(0);
            trace_material(pos, &mut sum);
            *known = (counts, sum.0);
        }
        let mut sum = Sum::<NET>(slot.sum + known.1);
        self.reach = trace_pieces(pos, slot.passed, &mut sum);
        blend(pos, sum.0)
    }
}

fn blend(pos: &Position, sum: i64) -> i32 {
    let mg = sum as i32;
    let eg = ((sum - mg as i64) >> 32) as i32;
    let units = phase_units(pos);
    let eg = eg as i64 * endgame_scale(pos, eg > 0) as i64 / 64;
    ((mg as i64 * units as i64 + eg * (24 - units) as i64) / (24 * 16)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Counts(Vec<i32>);
    impl Sink for Counts {
        fn add(&mut self, term: usize, count: i32) {
            self.0[term] += count;
        }
    }

    const FENS: [&str; 5] = [
        "r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N2N2/PP2BPPP/R1BQ1RK1 w - - 0 1",
        "8/2p2k2/1p1p4/3P1P2/1P2n3/4K3/2P3R1/8 b - - 0 1",
        "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        "2kr3r/ppp2p2/2n1b2p/2bqP1p1/8/P1N2NP1/1PP1QPBP/R4RK1 b - - 0 1",
        "8/1P3k2/8/3b4/8/p4B2/5PK1/8 w - - 0 1",
    ];

    #[test]
    fn swapping_the_colours_negates_every_term() {
        for fen in FENS {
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
            let other =
                Position::from_fen(&format!("{} {stm} {castling} - 0 1", board.join("/"))).unwrap();
            let sums = |p: &Position| {
                let mut s = Counts(vec![0; TERMS]);
                trace(p, &mut s);
                s.0
            };
            let negated: Vec<i32> = sums(&other).iter().map(|x| -x).collect();
            assert_eq!(sums(&pos), negated, "{fen}");
            let mut e = Evaluator::default();
            assert_eq!(e.white(&pos), -e.white(&other), "{fen}");
        }
    }

    #[test]
    fn the_evaluator_adds_up_the_traced_terms() {
        let mut e = Evaluator::default();
        for fen in FENS {
            let pos = Position::from_fen(fen).unwrap();
            let mut s = Counts(vec![0; TERMS]);
            trace(&pos, &mut s);
            let (mut mg, mut eg) = (0, 0);
            for (i, n) in s.0.iter().enumerate() {
                mg += n * i16::from_le_bytes([RAW[i * 4], RAW[i * 4 + 1]]) as i32;
                eg += n * i16::from_le_bytes([RAW[i * 4 + 2], RAW[i * 4 + 3]]) as i32;
            }
            for _ in 0..2 {
                assert_eq!(e.white(&pos), blend(&pos, ((eg as i64) << 32) + mg as i64), "{fen}");
            }
        }
    }
}
