//! A small neural evaluation, trained by `fit/netfit` on this engine's own games.
//!
//! Two views of the board, one from each side, share one input layer: a square for every
//! piece, in one of four sets chosen by where that side's king stands, mirrored so that the
//! king is on the e to h files. The two views, own side first, feed one output for each of
//! eight ranges of piece count.
//!
//! The input layer is a sum over pieces, so a view is kept for every king set and only the
//! pieces that differ from the last position seen there are added or taken away.
use crate::Position;
use std::sync::LazyLock;

pub const SETS: usize = 4;
pub const OUTPUTS: usize = 8;
pub const INPUTS: usize = 768;
/// A clipped unit's full range, and one unit of output weight.
pub const UNIT: i32 = 255;
pub const WEIGHT: i32 = 64;
/// Centipawns for an output of one.
pub const SCALE: i32 = 400;

/// The king's set and the square flip of a side's view. `king` is seen from that side.
#[inline(always)]
pub fn view(king: usize) -> (usize, usize) {
    let mirror = if king % 8 < 4 { 7 } else { 0 };
    let corner = (king ^ mirror) % 8 >= 6;
    let set = match king / 8 {
        0 if corner => 0,
        0 => 1,
        1 => 2,
        _ => 3,
    };
    (set, mirror)
}

#[inline(always)]
pub fn output(pieces: u32) -> usize {
    (pieces as usize - 2) / 4
}

/// The network built into the engine.
pub static NET: LazyLock<Net> =
    LazyLock::new(|| Net::parse(include_bytes!("net.bin")).expect("net.bin"));

pub struct Net {
    hidden: usize,
    /// The output corrects the handcrafted evaluation instead of replacing it.
    pub adds: bool,
    /// [set][own or enemy piece, 12][square][unit]
    input: Vec<i16>,
    input_bias: Vec<i16>,
    /// [output][own view, then enemy view]
    output: Vec<i16>,
    output_bias: Vec<i32>,
}

impl Net {
    /// Little-endian: hidden size (u32), `adds` (u32), then the four tables above.
    pub fn parse(raw: &[u8]) -> Option<Net> {
        let hidden = u32::from_le_bytes(raw.get(..4)?.try_into().ok()?) as usize;
        let counts = [SETS * INPUTS * hidden, hidden, OUTPUTS * 2 * hidden];
        let shorts = counts.iter().sum::<usize>();
        if hidden == 0 || hidden % 32 != 0 || raw.len() != 8 + shorts * 2 + OUTPUTS * 4 {
            return None;
        }
        let (words, bias) = raw[8..].split_at(shorts * 2);
        let mut words = words.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]));
        let mut take = |n: usize| words.by_ref().take(n).collect::<Vec<i16>>();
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

/// The last position summed for one side and king set.
struct Kept {
    pieces: [[u64; 6]; 2],
    sum: Vec<i16>,
}

/// One searcher's running sums. `kept` is indexed by side, king set and mirroring.
pub struct Views {
    kept: Vec<Kept>,
}

impl Views {
    pub fn new(net: &Net) -> Views {
        let kept = (0..2 * SETS * 2)
            .map(|_| Kept { pieces: [[0; 6]; 2], sum: net.input_bias.clone() })
            .collect();
        Views { kept }
    }

    /// Centipawns from the side to move.
    pub fn evaluate(&mut self, net: &Net, pos: &Position) -> i32 {
        let h = net.hidden;
        let mut at = [0; 2];
        for side in 0..2 {
            let flip = 56 * side;
            let king = pos.pieces[side][5].trailing_zeros() as usize ^ flip;
            let (set, mirror) = view(king);
            at[side] = (side * SETS + set) * 2 + usize::from(mirror != 0);
            let kept = &mut self.kept[at[side]];
            let table = &net.input[set * INPUTS * h..(set + 1) * INPUTS * h];
            for c in 0..2 {
                for t in 0..6 {
                    let (old, new) = (kept.pieces[c][t], pos.pieces[c][t]);
                    let mut changed = old ^ new;
                    while changed != 0 {
                        let sq = changed.trailing_zeros() as usize;
                        changed &= changed - 1;
                        let row = (((c ^ side) * 6 + t) * 64 + (sq ^ flip ^ mirror)) * h;
                        let row = &table[row..row + h];
                        if new >> sq & 1 != 0 {
                            kept.sum.iter_mut().zip(row).for_each(|(a, w)| *a = a.wrapping_add(*w));
                        } else {
                            kept.sum.iter_mut().zip(row).for_each(|(a, w)| *a = a.wrapping_sub(*w));
                        }
                    }
                    kept.pieces[c][t] = new;
                }
            }
        }
        let us = pos.stm.index();
        let out = output(pos.all.count_ones().min(32));
        let weights = &net.output[out * 2 * h..(out + 1) * 2 * h];
        let (own, enemy) = weights.split_at(h);
        let sum = dot(&self.kept[at[us]].sum, own) + dot(&self.kept[at[us ^ 1]].sum, enemy);
        let v = (sum / UNIT + net.output_bias[out]) as i64 * SCALE as i64;
        (v / (UNIT * WEIGHT) as i64) as i32
    }
}

/// Squared clipped units times their weights. A weight of at most 127 keeps the first product
/// inside 16 bits.
#[inline(always)]
fn dot(sum: &[i16], weights: &[i16]) -> i32 {
    sum.iter().zip(weights).fold(0i32, |a, (&x, &w)| {
        let x = x.clamp(0, UNIT as i16);
        a.wrapping_add(x.wrapping_mul(w) as i32 * x as i32)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::movegen::generate_legal_list;

    #[test]
    fn running_sums_match_a_fresh_start_after_every_move() {
        let mut views = Views::new(&NET);
        let mut pos =
            Position::from_fen("r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1")
                .unwrap();
        for step in 0..120 {
            let moves = generate_legal_list(&mut pos);
            if moves.is_empty() {
                break;
            }
            pos.make(moves.get(step * 7 % moves.len()));
            let fresh = Views::new(&NET).evaluate(&NET, &pos);
            assert_eq!(views.evaluate(&NET, &pos), fresh, "{}", pos.to_fen());
        }
    }

    #[test]
    fn swapping_the_colours_keeps_the_score() {
        let score = |fen: &str| Views::new(&NET).evaluate(&NET, &Position::from_fen(fen).unwrap());
        assert_eq!(
            score("2kr3r/ppp2p2/2n1b2p/2bqP1p1/8/P1N2NP1/1PP1QPBP/R4RK1 b - - 0 1"),
            score("r4rk1/1pp1qpbp/p1n2np1/8/2BQp1P1/2N1B2P/PPP2P2/2KR3R w - - 0 1"),
        );
    }
}
