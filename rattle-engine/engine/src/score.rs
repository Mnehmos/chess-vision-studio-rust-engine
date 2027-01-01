//! Adds up weights. Each holds a middlegame and an endgame value in one number.

use crate::weights::WEIGHTS;

pub struct Score {
    total: i32,
}

impl Score {
    pub fn new() -> Score {
        Score { total: 0 }
    }
    pub fn add(&mut self, side: usize, term: usize, count: i32) {
        let value = WEIGHTS[term] * count;
        if side == 0 { self.total += value } else { self.total -= value }
    }
    pub fn blend(&self, phase: i32) -> i32 {
        let late = (self.total + 0x8000) >> 16;
        let early = self.total - (late << 16);
        (early * phase + late * (24 - phase)) / 24
    }
}
