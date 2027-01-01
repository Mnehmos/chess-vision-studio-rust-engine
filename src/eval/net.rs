//! A small neural evaluation, trained by `fit/netfit` on this engine's own games.
//!
//! Two views of the board, one from each side, share one input layer: a square for every
//! piece, in one of eight sets chosen by where that side's king stands, mirrored so that the
//! king is on the e to h files. The two views, own side first, feed one output for each of
//! eight ranges of piece count.
//!
//! The input layer is a sum over pieces, so a view is kept for every king set and only the
//! pieces that differ from the last position seen there are added or taken away.
use crate::Position;
use std::sync::LazyLock;

pub const SETS: usize = 8;
pub const OUTPUTS: usize = 8;
/// A piece is attacked by the other side or not, and defended by its own or not.
pub const STATES: usize = 4;
pub const INPUTS: usize = STATES * 768;
/// A clipped unit's full range, and one unit of output weight.
pub const UNIT: i32 = 255;
pub const WEIGHT: i32 = 64;
/// Centipawns for an output of one.
pub const SCALE: i32 = 400;

/// The king's set and the square flip of a side's view. `king` is seen from that side.
#[inline(always)]
pub fn view(king: usize) -> (usize, usize) {
    let mirror = if king % 8 < 4 { 7 } else { 0 };
    let file = (king ^ mirror) % 8 - 4;
    let set = match king / 8 {
        0 => file,
        1 => 4 + file / 2,
        2 => 6,
        _ => 7,
    };
    (set, mirror)
}

#[inline(always)]
pub fn output(pieces: u32) -> usize {
    (pieces as usize - 2) / 4
}

/// An empty square in `Position::squares`.
const EMPTY: u8 = 255;

/// Each bit of a byte as the lowest bit of a byte of its own.
static SPREAD: [u64; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 * 8 {
        table[i / 8] |= ((i / 8 >> (i % 8) & 1) as u64) << (8 * (i % 8));
        i += 1;
    }
    table
};

/// Units summed at a time; the hidden size is a multiple.
const LANES: usize = 32;

#[derive(Clone, Copy)]
#[repr(align(64))]
struct Lane([i16; LANES]);

/// The network built into the engine.
pub static NET: LazyLock<Net> =
    LazyLock::new(|| Net::parse(include_bytes!("net.bin")).expect("net.bin"));

pub struct Net {
    hidden: usize,
    /// The output is added to the handcrafted evaluation, and does not stand alone.
    pub adds: bool,
    /// [set][attacked, defended][own or enemy piece, 12][square][unit]
    input: Vec<Lane>,
    input_bias: Vec<Lane>,
    /// [output][own view, then enemy view]
    output: Vec<Lane>,
    output_bias: Vec<i32>,
}

impl Net {
    /// Little-endian: hidden size (u32), `adds` (u32), then the four tables above.
    pub fn parse(raw: &[u8]) -> Option<Net> {
        let hidden = u32::from_le_bytes(raw.get(..4)?.try_into().ok()?) as usize;
        let counts = [SETS * INPUTS * hidden, hidden, OUTPUTS * 2 * hidden];
        let shorts = counts.iter().sum::<usize>();
        if hidden == 0 || hidden % LANES != 0 || raw.len() != 8 + shorts * 2 + OUTPUTS * 4 {
            return None;
        }
        let (words, bias) = raw[8..].split_at(shorts * 2);
        let mut lanes = words.chunks_exact(2 * LANES).map(|b| {
            Lane(std::array::from_fn(|i| i16::from_le_bytes([b[2 * i], b[2 * i + 1]])))
        });
        let mut take = |n: usize| {
            let mut table = Vec::with_capacity(n / LANES);
            crate::huge::advise(table.as_ptr(), table.capacity());
            table.extend(lanes.by_ref().take(n / LANES));
            table
        };
        Some(Net {
            hidden,
            adds: raw[4] != 0,
            input: take(counts[0]),
            input_bias: take(counts[1]),
            output: take(counts[2]),
            output_bias: bias
                .chunks_exact(4)
                .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect(),
        })
    }
}

/// One searcher's running sums, each a view of some position seen before. A new view starts from
/// the one that differs least: that of the same ply, of the last two plies, or the last one kept
/// for the same king set, which is the first to be of use after the king moved.
pub struct Views {
    /// Side, king set and mirroring of each view. The first `ZONES` views are one of each.
    zone: Vec<usize>,
    /// As in `Position`, with the state of each piece from bit 4 up.
    squares: Vec<[u8; 64]>,
    sums: Vec<Lane>,
}

const ZONES: usize = 2 * SETS * 2;

impl Views {
    /// For positions up to ply `depth`.
    pub fn new(net: &Net, depth: usize) -> Views {
        let n = ZONES + 2 * (depth + 1);
        Views {
            zone: (0..n).map(|i| if i < ZONES { i } else { usize::MAX }).collect(),
            squares: vec![[EMPTY; 64]; n],
            sums: net.input_bias.repeat(n),
        }
    }

    /// Centipawns from the side to move. `reach` is every square each side attacks, as
    /// `terms::reach` gives it. The answer does not depend on `ply`, only the speed does.
    pub fn evaluate(&mut self, net: &Net, pos: &Position, reach: [u64; 2], ply: usize) -> i32 {
        let h = net.hidden / LANES;
        // What stands on each square, and its state from bit 4 up.
        let mut now = [EMPTY; 64];
        let attacked = pos.occ[0] & reach[1] | pos.occ[1] & reach[0];
        let defended = pos.occ[0] & reach[0] | pos.occ[1] & reach[1];
        for (i, (to, from)) in now.chunks_exact_mut(8).zip(pos.squares().chunks_exact(8)).enumerate() {
            let eight = |set: u64| SPREAD[(set >> (8 * i)) as usize & 255];
            let states = eight(attacked) << 4 | eight(defended) << 5;
            let eight = u64::from_le_bytes(from.try_into().unwrap()) | states;
            to.copy_from_slice(&eight.to_le_bytes());
        }
        let at = |ply: usize, side: usize| ZONES + 2 * ply + side;
        for side in 0..2 {
            let flip = 56 * side;
            let king = pos.pieces[side][5].trailing_zeros() as usize ^ flip;
            let (set, mirror) = view(king);
            let zone = (side * SETS + set) * 2 + usize::from(mirror != 0);
            let to = at(ply, side);
            let differ = |i: usize| -> u32 {
                self.squares[i].iter().zip(&now).map(|(a, b)| u8::from(a != b)).sum::<u8>() as u32
            };
            let (mut from, mut least) = (zone, u32::MAX);
            for i in [at(ply.saturating_sub(1), side), to, at(ply.saturating_sub(2), side)] {
                if self.zone[i] == zone {
                    let n = differ(i);
                    if n < least {
                        (from, least) = (i, n);
                    }
                }
            }
            if least > 6 && differ(zone) < least {
                from = zone;
            }

            let table = &net.input[set * INPUTS * h..(set + 1) * INPUTS * h];
            // Rows to add and to take away: at most every piece before and after.
            let (mut rows, mut n) = ([[0usize; 32]; 2], [0usize; 2]);
            let old = self.squares[from];
            for i in 0..8 {
                let eight = |x: &[u8; 64]| u64::from_le_bytes(x[i * 8..][..8].try_into().unwrap());
                let mut changed = eight(&old) ^ eight(&now);
                while changed != 0 {
                    let byte = changed.trailing_zeros() as usize / 8;
                    changed &= !(0xFF << (8 * byte));
                    let sq = i * 8 + byte;
                    for (list, x) in [now[sq], old[sq]].into_iter().enumerate() {
                        if x != EMPTY {
                            let x = x as usize;
                            let plane = (x >> 3 & 1 ^ side) * 6 + (x & 7);
                            let row = (x / 16 * 12 + plane) * 64 + (sq ^ flip ^ mirror);
                            rows[list][n[list] & 31] = row * h;
                            n[list] += 1;
                        }
                    }
                }
            }
            for k in 0..h {
                let mut a = self.sums[from * h + k];
                for &row in &rows[0][..n[0]] {
                    let w = &table[row + k].0;
                    (0..LANES).for_each(|i| a.0[i] = a.0[i].wrapping_add(w[i]));
                }
                for &row in &rows[1][..n[1]] {
                    let w = &table[row + k].0;
                    (0..LANES).for_each(|i| a.0[i] = a.0[i].wrapping_sub(w[i]));
                }
                self.sums[to * h + k] = a;
                if from == zone {
                    self.sums[zone * h + k] = a;
                }
            }
            self.squares[to] = now;
            self.zone[to] = zone;
            if from == zone {
                self.squares[zone] = now;
            }
        }
        let us = pos.stm.index();
        let out = output(pos.all.count_ones().min(32));
        let (own, enemy) = net.output[out * 2 * h..(out + 1) * 2 * h].split_at(h);
        let sum = |side: usize| &self.sums[at(ply, side) * h..][..h];
        let sum = dot(sum(us), own) + dot(sum(us ^ 1), enemy);
        let v = (sum / UNIT + net.output_bias[out]) as i64 * SCALE as i64;
        (v / (UNIT * WEIGHT) as i64) as i32
    }
}

/// Squared clipped units times their weights. A weight of at most 127 keeps the first product
/// inside 16 bits.
#[inline(always)]
fn dot(sum: &[Lane], weights: &[Lane]) -> i32 {
    sum.iter().zip(weights).fold(0i32, |a, (s, w)| {
        s.0.iter().zip(&w.0).fold(a, |a, (&x, &w)| {
            let x = x.clamp(0, UNIT as i16);
            a.wrapping_add(x.wrapping_mul(w) as i32 * x as i32)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::terms;
    use crate::movegen::generate_legal_list;

    #[test]
    fn running_sums_match_a_fresh_start_after_every_move() {
        let mut views = Views::new(&NET, 8);
        let mut pos =
            Position::from_fen("r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1")
                .unwrap();
        for step in 0..120 {
            let moves = generate_legal_list(&mut pos);
            if moves.is_empty() {
                break;
            }
            pos.make(moves.get(step * 7 % moves.len()));
            let fresh = Views::new(&NET, 0).evaluate(&NET, &pos, terms::reach(&pos), 0);
            assert_eq!(views.evaluate(&NET, &pos, terms::reach(&pos), step * 5 % 9), fresh, "{}", pos.to_fen());
        }
    }

    #[test]
    fn swapping_the_colours_keeps_the_score() {
        let score = |fen: &str| {
            let pos = Position::from_fen(fen).unwrap();
            Views::new(&NET, 0).evaluate(&NET, &pos, terms::reach(&pos), 0)
        };
        assert_eq!(
            score("2kr3r/ppp2p2/2n1b2p/2bqP1p1/8/P1N2NP1/1PP1QPBP/R4RK1 b - - 0 1"),
            score("r4rk1/1pp1qpbp/p1n2np1/8/2BQp1P1/2N1B2P/PPP2P2/2KR3R w - - 0 1"),
        );
    }
}
