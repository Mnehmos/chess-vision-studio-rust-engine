//! Turns self-play records into rows for `fit/evaluation.py`.
//!
//!   evalfit OUT.bin RECORDS.jsonl...
//!
//! One row per quiet position: i16 current eval without the learned terms, i16 search score,
//! u8 result * 2, u8 phase, u16 term count, then (u16 term, i16 sum of signs) pairs.
use cvs_bitboard_core::eval::{evaluate_white_float_nonterminal, learned, phase_units, ValueWeights};
use cvs_bitboard_core::Position;
use std::io::Write;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut out = std::io::BufWriter::new(std::fs::File::create(args.next().unwrap()).unwrap());
    let weights = ValueWeights::default();
    let mut rows = 0;
    for path in args {
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let Ok(r) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let cp = r["cp"].as_i64().unwrap();
            if !r["quiet"].as_bool().unwrap() || cp.abs() > 1500 {
                continue;
            }
            let pos = Position::from_fen(r["fen"].as_str().unwrap()).unwrap();
            let units = phase_units(&pos);
            let mut sums = [0i16; learned::TERMS];
            learned::trace(&pos, |i, sign| sums[i] += sign as i16);
            let base = evaluate_white_float_nonterminal(&pos, &weights, None)
                - learned::contribution(&pos, units);
            let used: Vec<usize> = (0..sums.len()).filter(|&i| sums[i] != 0).collect();
            out.write_all(&(base.round() as i16).to_le_bytes()).unwrap();
            out.write_all(&(cp as i16).to_le_bytes()).unwrap();
            out.write_all(&[(r["res"].as_f64().unwrap() * 2.0) as u8, units as u8]).unwrap();
            out.write_all(&(used.len() as u16).to_le_bytes()).unwrap();
            for i in used {
                out.write_all(&(i as u16).to_le_bytes()).unwrap();
                out.write_all(&sums[i].to_le_bytes()).unwrap();
            }
            rows += 1;
        }
    }
    println!("{rows} rows");
}
