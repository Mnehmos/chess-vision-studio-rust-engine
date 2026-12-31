//! Opening-book generator for engine matches: distinct, near-level positions.
//!
//!   make_book --count N --seed S --out book.epd [--threads T] [--max-cp 100]
//!             [--nodes 10000] [--plies 8] [--exclude other.epd]
//!             [--nnue net.json --nnue-cal cal.json]
//!
//! Each position is the start position after `plies` random legal moves, kept only if a
//! fixed-node search scores it within `max-cp` of level. Positions are deduplicated on the
//! first four FEN fields, also against every `--exclude` book, so two books can be
//! guaranteed disjoint. The same arguments always write the same file, whatever `--threads`.
use cvs_bitboard_core::eval::{Nnue, ValueWeights};
use cvs_bitboard_core::movegen::{generate_legal, in_check};
use cvs_bitboard_core::search::{SearchOptions, Searcher};
use cvs_bitboard_core::Position;
use std::collections::HashSet;

const START_FEN: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn key(fen: &str) -> String {
    fen.split_whitespace().take(4).collect::<Vec<_>>().join(" ")
}

/// Candidate number `index` of the stream for `seed`: independent of thread scheduling.
fn candidate(seed: u64, index: u64, plies: u32) -> Option<Position> {
    let mut state = mix(seed) ^ mix(index.wrapping_mul(0xD134_2543_DE82_EF95));
    let mut pos = Position::from_fen(START_FEN).unwrap();
    for _ in 0..plies {
        let legal = generate_legal(&mut pos);
        if legal.is_empty() {
            return None;
        }
        state = mix(state);
        pos.make(legal[(state % legal.len() as u64) as usize]);
    }
    if in_check(&pos) || generate_legal(&mut pos).is_empty() {
        return None;
    }
    Some(pos)
}

fn load_cal(path: &str) -> Vec<(f64, f64)> {
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("read calibration"))
            .expect("parse calibration");
    v["points"]
        .as_array()
        .expect("calibration points")
        .iter()
        .map(|p| (p[0].as_f64().expect("x"), p[1].as_f64().expect("y")))
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let get = |flag: &str| -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1).cloned())
    };
    let num = |flag: &str, default: u64| -> u64 {
        get(flag).map_or(default, |s| s.parse().unwrap_or_else(|_| panic!("bad {flag}")))
    };
    let count = get("--count").expect("--count required").parse::<usize>().expect("--count");
    let seed = num("--seed", 1);
    let out = get("--out").expect("--out required");
    let threads = num("--threads", 4).max(1) as usize;
    let max_cp = num("--max-cp", 100) as i32;
    let nodes = num("--nodes", 10_000);
    let plies = num("--plies", 8) as u32;
    let nnue: Option<Nnue> = get("--nnue").map(|p| {
        let mut n = Nnue::load(&p, false).expect("load nnue");
        if let Some(c) = get("--nnue-cal") {
            n.set_calibration(&load_cal(&c));
        }
        n
    });

    let mut seen: HashSet<String> = HashSet::new();
    for (i, a) in args.iter().enumerate() {
        if a == "--exclude" {
            let text = std::fs::read_to_string(&args[i + 1]).expect("read --exclude");
            seen.extend(text.lines().filter(|l| !l.trim().is_empty()).map(key));
        }
    }

    let opts = SearchOptions {
        depth: 60,
        max_nodes: Some(nodes),
        // No TT: a position's score must not depend on what the same searcher saw before.
        use_tt: false,
        qsearch_tt: false,
        ..Default::default()
    };
    let mut book: Vec<String> = Vec::with_capacity(count);
    let chunk = 256u64;
    let mut next = 0u64;
    while book.len() < count {
        // A fixed block of candidates per pass, merged in index order: deterministic.
        let block = chunk * threads as u64;
        let mut found: Vec<(u64, String)> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..threads as u64)
                .map(|t| {
                    let nnue = &nnue;
                    scope.spawn(move || {
                        let base = ValueWeights::default();
                        let mut s = match nnue {
                            Some(n) => Searcher::with_nnue(base, None, n.clone()),
                            None => Searcher::new(base, None),
                        };
                        let mut kept = Vec::new();
                        for index in (next + t..next + block).step_by(threads) {
                            let Some(mut pos) = candidate(seed, index, plies) else {
                                continue;
                            };
                            let r = s.search(&mut pos, opts);
                            if r.best_move.is_some() && r.score_cp.abs() <= max_cp {
                                kept.push((index, pos.to_fen()));
                            }
                        }
                        kept
                    })
                })
                .collect();
            workers.into_iter().flat_map(|w| w.join().unwrap()).collect()
        });
        found.sort_by_key(|(index, _)| *index);
        for (_, fen) in found {
            let k = key(&fen);
            if book.len() < count && seen.insert(k.clone()) {
                book.push(k);
            }
        }
        next += block;
        eprintln!("{} of {count} positions from {next} candidates", book.len());
        assert!(next < 1000 * count as u64 + 100_000, "filter accepts too few positions");
    }
    std::fs::write(&out, book.join("\n") + "\n").expect("write book");
}
