//! Fixed-node diagnostic interface (docs/CLASSICAL_EVAL_EXPERIMENT.md Phase 5 / #6).
//!
//! The experiment's decision gates rest on deterministic, cold, single-thread, fixed-node
//! comparisons. These tests pin the serve contract that makes those comparisons trustworthy:
//! a node budget is honoured exactly, cold runs are byte-reproducible, a prior search cannot
//! alter a cold result, and a warm (persisted-TT) run genuinely carries state forward.
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

const FEN: &str = "r1bqkbnr/pppp1ppp/2n5/1B2p3/4P3/5N2/PPPP1PPP/RNBQK2R w KQkq - 3 4";
const BUDGET: u64 = 20_000;

/// Feed one serve process the given request lines (a `quit` is appended) and return the
/// parsed JSON responses in order.
fn serve(requests: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_analyze"))
        .args(["--serve", "--depth", "30"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        for req in requests {
            writeln!(stdin, "{req}").unwrap();
        }
        writeln!(stdin, "quit").unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn go(isolation: &str) -> Value {
    serde_json::json!({
        "cmd": "go",
        "fen": FEN,
        "nodeBudget": BUDGET,
        "diagnosticIsolation": isolation,
    })
}

/// The decision fields that must match for two runs to count as "the same result".
fn decision(v: &Value) -> (String, i64, u64, u64) {
    (
        v["uci"].as_str().unwrap().to_string(),
        v["scoreCp"].as_i64().unwrap(),
        v["depth"].as_u64().unwrap(),
        v["nodes"].as_u64().unwrap(),
    )
}

#[test]
fn cold_fixed_node_is_deterministic_and_honours_the_budget() {
    let out = serve(&[go("cold"), go("cold")]);
    assert_eq!(out.len(), 2);

    // Identical cold requests -> identical decision.
    assert_eq!(decision(&out[0]), decision(&out[1]), "cold runs must be reproducible");

    for v in &out {
        let d = &v["diagnostic"];
        assert_eq!(d["isolation"], "cold");
        assert_eq!(d["requestedNodes"].as_u64().unwrap(), BUDGET);
        // The budget is a hard ceiling: consumed == requested (search stops exactly on it).
        assert_eq!(d["consumedNodes"].as_u64().unwrap(), BUDGET, "budget must bind exactly");
        assert_eq!(d["consumedNodes"], v["nodes"], "consumedNodes mirrors telemetry nodes");
        assert_eq!(d["singleThread"], true, "diagnostic search is single-thread");
        assert_eq!(d["book"], false, "book is off unless declared");
    }
}

#[test]
fn a_prior_search_cannot_alter_a_cold_result() {
    // Standalone cold baseline.
    let baseline = serve(&[go("cold")]);
    // Two warm searches (which populate + carry the TT) followed by a cold search on the
    // same position. Cold builds a fresh searcher, so its result must equal the baseline.
    let mixed = serve(&[go("warm"), go("warm"), go("cold")]);
    assert_eq!(mixed.len(), 3);

    assert_eq!(
        decision(&baseline[0]),
        decision(&mixed[2]),
        "a cold result must be independent of any prior (warm) search"
    );
    assert_eq!(mixed[2]["diagnostic"]["isolation"], "cold");
}

#[test]
fn warm_carries_the_transposition_table_forward() {
    // Same position, same node budget, back to back under warm isolation. The second warm
    // search reuses the aged TT, so the identical budget takes it deeper: proof that warm state
    // actually carries. One position can go the other way, so the gain is over several.
    let fens = [
        FEN,
        "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
        "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1",
        "r4rk1/1pp1qppp/p1np1n2/2b1p1B1/2B1P1b1/P1NP1N2/1PP1QPPP/R4RK1 w - - 0 10",
        "rnbqkb1r/pp2pppp/3p1n2/8/3NP3/2N5/PPP2PPP/R1BQKB1R b KQkq - 2 5",
    ];
    let (mut first, mut second) = (0, 0);
    for fen in fens {
        let mut request = go("warm");
        request["fen"] = fen.into();
        let out = serve(&[request.clone(), request]);
        assert_eq!(out.len(), 2);
        first += out[0]["depth"].as_u64().unwrap();
        second += out[1]["depth"].as_u64().unwrap();
        assert_eq!(out[1]["diagnostic"]["isolation"], "warm");
        assert_eq!(out[1]["diagnostic"]["consumedNodes"].as_u64().unwrap(), BUDGET);
    }
    println!("depths: first={first} second={second}");
    assert!(
        second > first,
        "warm reuse must gain depth at a fixed budget: first={first} second={second}"
    );
}
