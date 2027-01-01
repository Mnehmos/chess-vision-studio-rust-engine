//! Minimal UCI front-end — the cutechess-cli / external-tournament interface.
//!
//! Supports the subset every match harness needs:
//!   uci / isready / ucinewgame / quit
//!   position (startpos | fen <fen>) [moves m1 m2 ...]
//!   go [movetime N] [nodes N] [depth D] [wtime N btime N winc N binc N] [infinite] [ponder]
//!   ponderhit / stop
//!
//! Pondering (the promoted bot-layer design, single-prediction UCI form):
//! every bestmove carries `ponder <pv2>`; on `go ponder` the search runs on a
//! worker thread with no time limit while the main loop keeps reading stdin.
//! `ponderhit` arms the normal clock budget from that moment and the result
//! prints when the search lands; `stop` (ponder miss) aborts immediately.
//! The TT persists across searches, so even a missed ponder warms the next go.
//!
//! Weights load exactly like `analyze`: --base w.json --rung2 r.json
//! (paths resolve from the cwd cutechess launches us in, so pass absolute
//! paths in the engine config). The clock policy mirrors the Lichess bot:
//! spend ~1/30 of remaining time + most of the increment, floor 50ms.
use cvs_bitboard_core::eval::{Nnue, Rung2Weights, ValueWeights};
use cvs_bitboard_core::movegen::generate_legal;
use cvs_bitboard_core::search::{SearchOptions, SearchResult, Searcher};
use cvs_bitboard_core::Position;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const START_FEN: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
const DEPTH_CAP: u32 = 30;

/// In-flight background search (go ponder / go infinite): the worker owns the
/// Searcher and hands it back.
struct Ponder {
    handle: std::thread::JoinHandle<(SearchResult, Searcher)>,
    stop: Arc<AtomicBool>,
    /// Clock budget (ms) to grant after ponderhit, from the go-ponder clocks.
    budget: u64,
    /// `go infinite` reuses the worker plumbing; ponderhit must not arm it.
    infinite: bool,
}

fn print_result(out: &mut impl Write, r: &SearchResult, pos: &Position) {
    let score = match r.mate {
        Some(m) => format!("mate {m}"),
        None => format!("cp {}", r.score_cp),
    };
    let pv: Vec<String> = r.pv.iter().map(|m| m.to_uci()).collect();
    let _ = writeln!(
        out,
        "info depth {} score {} nodes {} time {} pv {}",
        r.depth,
        score,
        r.telemetry.nodes,
        r.telemetry.elapsed_ms,
        pv.join(" ")
    );
    match r.best_move {
        Some(m) => {
            // The PV comes from a TT walk, so pv[1] can be stale (an entry
            // overwritten by a sibling search) and occasionally ILLEGAL after
            // the best move — GUIs warn and skip the hint. Validate it.
            let hint = r.pv.get(1).and_then(|p| {
                let mut after = pos.clone();
                let legal_best = generate_legal(&mut after)
                    .iter()
                    .any(|mv| mv.to_uci() == m.to_uci());
                if !legal_best {
                    return None;
                }
                after.make(m);
                generate_legal(&mut after)
                    .iter()
                    .find(|mv| mv.to_uci() == p.to_uci())
                    .map(|_| format!(" ponder {}", p.to_uci()))
            });
            let _ = writeln!(out, "bestmove {}{}", m.to_uci(), hint.unwrap_or_default());
        }
        None => {
            // Aborted before any iteration completed (movetime 0, go nodes 1,
            // immediate ponder-miss stop): `0000` is an illegal move and a
            // tournament forfeit. Fall back to any legal move; 0000 stays
            // correct only when the side to move truly has none (mate /
            // stalemate adjudication).
            let mut probe = pos.clone();
            match generate_legal(&mut probe).iter().next().copied() {
                Some(m) => {
                    let _ = writeln!(
                        out,
                        "info string no completed iteration; legal-move fallback {}",
                        m.to_uci()
                    );
                    let _ = writeln!(out, "bestmove {}", m.to_uci());
                }
                None => {
                    let _ = writeln!(out, "bestmove 0000");
                }
            }
        }
    }
}

const MAX_HASH_MB: usize = 65_536;
const MAX_THREADS: usize = 256;

// The `abort_ponder!` macro restores the searcher recovered from the ponder thread
// (`searcher = Some(s)`); at call sites that immediately rebuild the searcher afterwards that store
// is dead, but it is INTENTIONAL — the restore must happen at the sites that DO reuse it, and a
// macro can't be conditional per call site. So this single intentional unused-assignment is allowed.
#[allow(unused_assignments)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let get = |flag: &str| -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1).cloned())
    };
    let base: ValueWeights = match get("--base") {
        Some(p) => serde_json::from_str(&std::fs::read_to_string(p).expect("base weights"))
            .expect("parse base"),
        None => ValueWeights::default(),
    };
    let rung2: Option<Rung2Weights> = get("--rung2").map(|p| {
        serde_json::from_str(&std::fs::read_to_string(p).expect("rung2 weights"))
            .expect("parse rung2")
    });

    let allow_unverified = args.iter().any(|a| a == "--allow-unverified-net")
        || std::env::var("CVS_RUST_ALLOW_UNVERIFIED")
            .map(|v| v.trim() == "1")
            .unwrap_or(false);
    let eval_cal = get("--nnue-cal").map(|p| load_eval_cal(&p));
    let quant = args.iter().any(|a| a == "--quant-eval");
    let nnue: Option<Nnue> = get("--nnue").map(|p| {
        let mut n = Nnue::load(&p, allow_unverified).expect("load nnue");
        if let Some(c) = &eval_cal {
            n.set_calibration(c);
        }
        if quant {
            n.quantize();
        }
        n
    });
    let helper_nnue: Option<Nnue> =
        get("--helper-nnue").map(|p| Nnue::load(&p, allow_unverified).expect("load helper nnue"));
    let syzygy_path = get("--syzygy");
    let mut book_path = get("--book");
    // The options a GUI can set. They outlast `ucinewgame`, as the protocol asks.
    let mut threads: usize = get("--threads").and_then(|s| s.parse().ok()).unwrap_or(1);
    let mut hash_mb = 64;
    // pyrrhic's tablebase init is PROCESS-GLOBAL: a second TableBases::new returns
    // AlreadyInitialized. Both binaries rebuild the searcher per search/newgame, so the
    // handle is created once here and shared into every searcher — otherwise only the
    // very first search of the process would see tablebases.
    let mut tb_handle: Option<Arc<cvs_bitboard_core::syzygy::Syzygy>> = match &syzygy_path {
        Some(path) => match cvs_bitboard_core::syzygy::Syzygy::new(path) {
            Ok(tb) => Some(Arc::new(tb)),
            // Never silent: a tablebase path that does not load is a strength bug.
            Err(e) => {
                eprintln!("warning: {e}");
                None
            }
        },
        None => None,
    };
    let mk = |tb_handle: &Option<Arc<cvs_bitboard_core::syzygy::Syzygy>>, book_path: &Option<String>, hash_mb: usize| {
        let mut searcher = match &nnue {
            Some(n) => Searcher::with_nnue(base, rung2, n.clone()),
            None => Searcher::new(base, rung2),
        };
        if let Some(n) = &helper_nnue {
            searcher.set_helper_nnue(Some(n.clone()));
        }
        searcher.set_hash(hash_mb);
        if let Some(tb) = tb_handle {
            searcher.tb = Some(tb.clone());
        }
        if let Some(path) = book_path {
            if let Ok(b) = cvs_bitboard_core::book::Book::new(path) {
                searcher.book = Some(Arc::new(std::sync::Mutex::new(b)));
            }
        }
        searcher
    };
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    let mut pos = Position::from_fen(START_FEN).unwrap();
    let mut searcher: Option<Searcher> = Some(mk(&tb_handle, &book_path, hash_mb));
    let mut ponder: Option<Ponder> = None;

    // Abort an in-flight ponder without printing (position/newgame/quit while
    // pondering — shouldn't happen with a conforming GUI, but never wedge).
    macro_rules! abort_ponder {
        () => {
            if let Some(p) = ponder.take() {
                p.stop.store(true, Ordering::Relaxed);
                if let Ok((_, s)) = p.handle.join() {
                    searcher = Some(s);
                }
            }
        };
    }

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let mut tok = line.split_whitespace();
        match tok.next() {
            Some("uci") => {
                let _ = writeln!(out, "id name CVS Bitboard Core");
                let _ = writeln!(out, "id author Chess Vision Studio (MIT)");
                let _ = writeln!(out, "option name Hash type spin default 64 min 1 max {MAX_HASH_MB}");
                let _ = writeln!(out, "option name Threads type spin default {threads} min 1 max {MAX_THREADS}");
                let _ = writeln!(out, "option name Ponder type check default false");
                let _ = writeln!(out, "option name SyzygyPath type string default <empty>");
                let _ = writeln!(out, "option name BookPath type string default <empty>");
                let _ = writeln!(out, "uciok");
            }
            Some("isready") => {
                let _ = writeln!(out, "readyok");
            }
            Some("setoption") => {
                let rest: Vec<&str> = tok.collect();
                if rest.first() == Some(&"name") {
                    let mut name_idx = 1;
                    while name_idx < rest.len() && rest[name_idx] != "value" {
                        name_idx += 1;
                    }
                    let name = rest[1..name_idx].join(" ");
                    if name_idx < rest.len() {
                        let value = rest[name_idx + 1..].join(" ");
                        // Option names are not case sensitive.
                        if name.eq_ignore_ascii_case("Hash") {
                            if let Ok(n) = value.parse::<usize>() {
                                hash_mb = n.clamp(1, MAX_HASH_MB);
                                abort_ponder!();
                                if let Some(s) = &mut searcher {
                                    s.set_hash(hash_mb);
                                }
                            }
                        } else if name.eq_ignore_ascii_case("Threads") {
                            if let Ok(n) = value.parse::<usize>() {
                                threads = n.clamp(1, MAX_THREADS);
                            }
                        } else if name.eq_ignore_ascii_case("SyzygyPath") {
                            if !value.is_empty() && value != "<empty>" {
                                if let Ok(tb) = cvs_bitboard_core::syzygy::Syzygy::new(&value) {
                                    tb_handle = Some(Arc::new(tb));
                                    if let Some(s) = &mut searcher {
                                        s.tb = tb_handle.clone();
                                    }
                                }
                            }
                        } else if name.eq_ignore_ascii_case("BookPath") && !value.is_empty() && value != "<empty>" {
                            if let Ok(b) = cvs_bitboard_core::book::Book::new(&value) {
                                if let Some(s) = &mut searcher {
                                    s.book = Some(Arc::new(std::sync::Mutex::new(b)));
                                }
                                book_path = Some(value);
                            }
                        }
                    }
                }
            }
            Some("ucinewgame") => {
                abort_ponder!();
                searcher = Some(mk(&tb_handle, &book_path, hash_mb));
                pos = Position::from_fen(START_FEN).unwrap();
            }
            Some("position") => {
                abort_ponder!();
                let rest: Vec<&str> = tok.collect();
                let (fen, moves_at) = match rest.first() {
                    Some(&"startpos") => (START_FEN.to_string(), 1),
                    Some(&"fen") => {
                        // FEN is the next 6 tokens (cutechess always sends all six).
                        let end = (1 + 6).min(rest.len());
                        (rest[1..end].join(" "), end)
                    }
                    _ => continue,
                };
                let Ok(mut p) = Position::from_fen(&fen) else {
                    continue;
                };
                let mut idx = moves_at;
                if rest.get(idx) == Some(&"moves") {
                    idx += 1;
                    while let Some(m) = rest.get(idx) {
                        let legal = generate_legal(&mut p);
                        match legal.iter().find(|mv| mv.to_uci() == *m) {
                            Some(&mv) => p.make(mv),
                            None => break, // illegal/unknown move: keep the last good position
                        }
                        idx += 1;
                    }
                }
                pos = p;
            }
            Some("go") => {
                // A new go supersedes any in-flight background search (non-
                // conforming GUI sequence; also keeps the searcher taken below).
                abort_ponder!();
                let mut movetime: Option<u64> = None;
                let mut depth: Option<u32> = None;
                let mut nodes: Option<u64> = None;
                let mut wtime: Option<u64> = None;
                let mut btime: Option<u64> = None;
                let mut winc: u64 = 0;
                let mut binc: u64 = 0;
                let mut pondering = false;
                let mut infinite = false;
                let rest: Vec<&str> = tok.collect();
                let mut i = 0;
                while i < rest.len() {
                    let val = |j: usize| rest.get(j + 1).and_then(|v| v.parse::<u64>().ok());
                    match rest[i] {
                        "movetime" => movetime = val(i),
                        "depth" => depth = val(i).map(|v| v as u32),
                        "nodes" => nodes = val(i),
                        "wtime" => wtime = val(i),
                        "btime" => btime = val(i),
                        "winc" => winc = val(i).unwrap_or(0),
                        "binc" => binc = val(i).unwrap_or(0),
                        "ponder" => {
                            pondering = true;
                            i += 1;
                            continue;
                        }
                        "infinite" => {
                            infinite = true;
                            i += 1;
                            continue;
                        }
                        _ => {
                            i += 1;
                            continue;
                        }
                    }
                    i += 2;
                }
                let white_to_move = pos.stm == cvs_bitboard_core::Color::White;
                let (my_time, my_inc) = if white_to_move {
                    (wtime, winc)
                } else {
                    (btime, binc)
                };
                let budget: Option<u64> = movetime
                    .or_else(|| my_time.map(|t| (t / 30 + my_inc * 4 / 5).clamp(50, 10_000)));
                // --smarttime: soft/hard split instead of the flat budget. Soft
                // is the iteration-boundary target; hard caps runaway thinks
                // and is enforced by the existing mid-search deadline.
                let smart = args.iter().any(|a| a == "--smarttime") && movetime.is_none();
                // The no-net search always gets the split, and plans on fewer moves to go,
                // because it stops early when its choice is settled.
                let split = nnue.is_none()
                    && my_time.is_some()
                    && movetime.is_none()
                    && !args.iter().any(|a| a == "--no-smarttime");
                let (soft, hard) = if split {
                    let t = my_time.unwrap_or(1_000).saturating_sub(15).max(1);
                    let soft = (t / 22 + my_inc * 3 / 4).min(t / 3).max(1);
                    (Some(soft), Some((soft * 5).min(t * 2 / 5).max(1)))
                } else if smart {
                    let t = my_time.unwrap_or(1_000);
                    let soft = (t / 25 + my_inc * 3 / 4).clamp(30, 8_000);
                    let hard = (soft * 4).min(t / 6).max(soft).min(12_000);
                    (Some(soft), Some(hard))
                } else {
                    (None, budget)
                };
                // `go nodes N` is a fixed-node diagnostic search: node-bounded (not
                // time-bounded) and forced single-thread by search() for determinism.
                let fixed_nodes = nodes.is_some();
                let opts = SearchOptions {
                    depth: depth.unwrap_or(DEPTH_CAP),
                    // Clamp to >=1: a 0-node search would emit a null `bestmove 0000`.
                    max_nodes: nodes.map(|n| n.max(1)),
                    // go infinite ignores clock tokens (UCI spec): search runs
                    // until stop or the depth cap.
                    max_time_ms: if fixed_nodes || depth.is_some() || pondering || infinite {
                        None
                    } else {
                        hard
                    },
                    soft_time_ms: if fixed_nodes || depth.is_some() || pondering || infinite {
                        None
                    } else {
                        soft
                    },
                    threads,
                    ..Default::default()
                }
                .with_cli_flags(&args);
                if pondering || infinite {
                    // Opponent-clock / unbounded analysis search: the worker
                    // runs free while the main loop keeps reading stdin.
                    // ponder: ponderhit arms `budget` from that moment, stop
                    // (miss) aborts; infinite: stop joins and prints, and the
                    // depth cap ends it naturally.
                    let stop = Arc::new(AtomicBool::new(false));
                    let mut s = searcher.take().expect("searcher");
                    let mut p = pos.clone();
                    let st = Arc::clone(&stop);
                    let handle = std::thread::spawn(move || {
                        s.set_stop(Some(st));
                        let r = s.search(&mut p, opts);
                        s.set_stop(None);
                        (r, s)
                    });
                    ponder = Some(Ponder {
                        handle,
                        stop,
                        budget: budget.unwrap_or(1_000),
                        infinite,
                    });
                } else {
                    let s = searcher.as_mut().expect("searcher");
                    let r = s.search(&mut pos, opts);
                    print_result(&mut out, &r, &pos);
                }
            }
            Some("ponderhit") => {
                // Only pairs with go ponder; ignore it against go infinite.
                let arms_clock = ponder.as_ref().map(|p| !p.infinite).unwrap_or(false);
                if arms_clock {
                    if let Some(p) = ponder.take() {
                        // Prediction confirmed: grant the normal budget from now.
                        let stop = Arc::clone(&p.stop);
                        let ms = p.budget;
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(ms));
                            stop.store(true, Ordering::Relaxed);
                        });
                        if let Ok((r, s)) = p.handle.join() {
                            searcher = Some(s);
                            print_result(&mut out, &r, &pos);
                        }
                    }
                }
            }
            Some("stop") => {
                if let Some(p) = ponder.take() {
                    p.stop.store(true, Ordering::Relaxed);
                    if let Ok((r, s)) = p.handle.join() {
                        searcher = Some(s);
                        // Protocol requires a bestmove on stop, ponder miss or
                        // go infinite alike.
                        print_result(&mut out, &r, &pos);
                    }
                }
                // Plain go searches are synchronous and bounded; nothing to stop.
            }
            Some("quit") => {
                abort_ponder!();
                break;
            }
            _ => {}
        }
        let _ = out.flush();
    }
}


/// (--nnue-cal) Load an oracle-fitted output calibration curve:
/// {"points": [[|raw|, |calibrated|], ...]} sorted, starting at 0.
fn load_eval_cal(path: &str) -> Vec<(f64, f64)> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let v: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {path}: {e}"));
    let pts = v["points"]
        .as_array()
        .unwrap_or_else(|| panic!("{path}: missing points"));
    let mut out: Vec<(f64, f64)> = pts
        .iter()
        .filter_map(|p| {
            let a = p.as_array()?;
            Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?))
        })
        .collect();
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    out
}
