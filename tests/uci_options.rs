//! The options a chess GUI sets over UCI, and that they outlast `ucinewgame`.
use std::io::Write;
use std::process::{Command, Stdio};

fn talk(lines: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_uci"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.as_mut().unwrap().write_all(lines.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn hash_and_threads_are_offered() {
    let out = talk("uci\nquit\n");
    assert!(out.contains("option name Hash type spin default 64 min 1 "), "{out}");
    assert!(out.contains("option name Threads type spin default 1 min 1 "), "{out}");
}

#[test]
fn several_threads_still_answer_with_a_legal_move() {
    // One legal move, a mate in one, and a mated side.
    let out = talk(
        "setoption name Threads value 3\nsetoption name Hash value 2\nucinewgame\n\
         position fen 7k/8/8/8/8/8/5q2/7K w - - 0 1\ngo depth 6\n\
         position fen 6k1/5ppp/8/8/8/8/5PPP/3R2K1 w - - 0 1\ngo depth 6\n\
         position fen 3R2k1/5ppp/8/8/8/8/5PPP/6K1 b - - 0 1\ngo depth 6\nquit\n",
    );
    let moves: Vec<&str> = out.lines().filter_map(|l| l.strip_prefix("bestmove ")).collect();
    assert_eq!(moves.len(), 3, "{out}");
    assert!(moves[0].starts_with("h1") || moves[0] == "0000", "{out}");
    assert_eq!(moves[1], "d1d8");
    assert_eq!(moves[2], "0000");
}

#[test]
fn hash_size_changes_the_search_and_outlasts_a_new_game() {
    let search = "position startpos\ngo nodes 200000\n";
    // Everything the search reports, without the times.
    let told = |lines: String| {
        let strip = |l: &str| {
            let (head, tail) = l.split_once(" time ").unwrap();
            format!("{head} {}", tail.split_once(' ').unwrap().1)
        };
        talk(&lines).lines().filter(|l| l.starts_with("info depth")).map(strip).collect::<Vec<_>>()
    };
    let small = told(format!("setoption name Hash value 1\n{search}quit\n"));
    let kept = told(format!("setoption name hash value 1\nucinewgame\n{search}quit\n"));
    let default = told(format!("{search}quit\n"));
    assert_eq!(small, kept);
    assert_ne!(small, default, "1 MB and 64 MB gave the same search");
}
