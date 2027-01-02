//! A small neural evaluation, trained by `fit/netfit` on this engine's own games,
//! and then on Stockfish's scores and its net's judgment of their positions.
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

/// What stands on each square, as in `Position::squares`, with its state from bit 4 up.
#[derive(Clone, Copy)]
#[repr(align(64))]
struct Board([u8; 64]);

#[cfg(all(target_arch = "x86_64", target_feature = "avx512bw"))]
impl Board {
    #[inline(always)]
    fn mark(self, attacked: u64, defended: u64) -> Board {
        use std::arch::x86_64::*;
        // SAFETY: the instructions are there by the condition above, and a `Board` is 64 aligned
        // bytes.
        unsafe {
            let x = _mm512_load_si512(self.0.as_ptr().cast());
            let x = _mm512_or_si512(x, _mm512_maskz_set1_epi8(attacked, 1 << 4));
            let x = _mm512_or_si512(x, _mm512_maskz_set1_epi8(defended, 1 << 5));
            let mut out = self;
            _mm512_store_si512(out.0.as_mut_ptr().cast(), x);
            out
        }
    }

    /// The squares where two boards differ.
    #[inline(always)]
    fn differ(&self, other: &Board) -> u64 {
        use std::arch::x86_64::*;
        // SAFETY: as in `mark`.
        unsafe {
            let load = |b: &Board| _mm512_load_si512(b.0.as_ptr().cast());
            _mm512_cmpneq_epi8_mask(load(self), load(other))
        }
    }
}

#[cfg(not(all(target_arch = "x86_64", target_feature = "avx512bw")))]
impl Board {
    #[inline(always)]
    fn mark(mut self, attacked: u64, defended: u64) -> Board {
        for (i, x) in self.0.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let eight = |set: u64| SPREAD[(set >> (8 * i)) as usize & 255];
            let states = eight(attacked) << 4 | eight(defended) << 5;
            *x = (u64::from_le_bytes(*x) | states).to_le_bytes();
        }
        self
    }

    /// The squares where two boards differ.
    #[inline(always)]
    fn differ(&self, other: &Board) -> u64 {
        let eights = self.0.as_chunks::<8>().0.iter().zip(other.0.as_chunks::<8>().0);
        eights.enumerate().fold(0, |all, (i, (a, b))| {
            let x = u64::from_le_bytes(*a) ^ u64::from_le_bytes(*b);
            // The top bit of each byte that is not zero, then the eight of them side by side.
            const LOW: u64 = 0x7F7F_7F7F_7F7F_7F7F;
            let some = ((x & LOW) + LOW | x) & !LOW;
            all | ((some >> 7).wrapping_mul(0x0102_0408_1020_4080) >> 56) << (8 * i)
        })
    }
}

/// Each bit of a byte as the lowest bit of a byte of its own.
#[cfg(not(all(target_arch = "x86_64", target_feature = "avx512bw")))]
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
    /// [set][attacked, defended][own or enemy piece, 12][square][unit]
    input: Vec<Lane>,
    input_bias: Vec<Lane>,
    /// [output][own view, then enemy view]
    output: Vec<Lane>,
    output_bias: Vec<i32>,
}

impl Net {
    /// Little-endian: hidden size (u32), a zero (u32), then the four tables above.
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
    squares: Vec<Board>,
    sums: Vec<Lane>,
}

const ZONES: usize = 2 * SETS * 2;

impl Views {
    /// For positions up to ply `depth`.
    pub fn new(net: &Net, depth: usize) -> Views {
        let n = ZONES + 2 * (depth + 1);
        Views {
            zone: (0..n).map(|i| if i < ZONES { i } else { usize::MAX }).collect(),
            squares: vec![Board([EMPTY; 64]); n],
            sums: net.input_bias.repeat(n),
        }
    }

    /// Centipawns from the side to move. `reach` is every square each side attacks, as
    /// `terms::reach` gives it. The answer does not depend on `ply`, only the speed does.
    pub fn evaluate(&mut self, net: &Net, pos: &Position, reach: [u64; 2], ply: usize) -> i32 {
        let h = net.hidden / LANES;
        // What stands on each square, and its state from bit 4 up.
        let attacked = pos.occ[0] & reach[1] | pos.occ[1] & reach[0];
        let defended = pos.occ[0] & reach[0] | pos.occ[1] & reach[1];
        let now = Board(*pos.squares()).mark(attacked, defended);
        let at = |ply: usize, side: usize| ZONES + 2 * ply + side;
        for side in 0..2 {
            let flip = 56 * side;
            let king = pos.pieces[side][5].trailing_zeros() as usize ^ flip;
            let (set, mirror) = view(king);
            let zone = (side * SETS + set) * 2 + usize::from(mirror != 0);
            let to = at(ply, side);
            let differ = |i: usize| self.squares[i].differ(&now).count_ones();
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
            let mut changed = old.differ(&now);
            while changed != 0 {
                let sq = changed.trailing_zeros() as usize;
                changed &= changed - 1;
                for (list, x) in [now.0[sq], old.0[sq]].into_iter().enumerate() {
                    if x != EMPTY {
                        let x = x as usize;
                        let plane = (x >> 3 & 1 ^ side) * 6 + (x & 7);
                        let row = (x / 16 * 12 + plane) * 64 + (sq ^ flip ^ mirror);
                        rows[list][n[list] & 31] = row * h;
                        n[list] += 1;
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
