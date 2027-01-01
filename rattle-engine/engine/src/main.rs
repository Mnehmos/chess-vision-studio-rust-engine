//! A chess engine that speaks UCI.

mod bits;
mod board;
mod eval;
mod score;
mod search;
mod weights;

use board::{Board, Move};
use search::{Limits, Search};
use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

const START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
const MARGIN: u64 = 20;

struct Engine {
    board: Board,
    past: Vec<u64>,
    stop: Arc<AtomicBool>,
    idle: Option<Search>,
    busy: Option<JoinHandle<Search>>,
}

fn find(board: &Board, text: &str) -> Option<Move> {
    let legal = board.legal_moves();
    for i in 0..legal.len {
        if board::show(legal.list[i]) == text {
            return Some(legal.list[i]);
        }
    }
    None
}

impl Engine {
    /// Waits for the search to end, and takes back its memory.
    fn rest(&mut self) -> &mut Search {
        if let Some(thread) = self.busy.take() {
            self.stop.store(true, Ordering::Relaxed);
            self.idle = Some(thread.join().unwrap());
        }
        self.idle.as_mut().unwrap()
    }

    fn position(&mut self, words: &[&str]) {
        self.rest();
        let split = words.iter().position(|w| *w == "moves").unwrap_or(words.len());
        let fen = if words.get(1) == Some(&"fen") { words[2..split].join(" ") } else { String::from(START) };
        let Some(mut board) = Board::from_fen(&fen) else {
            println!("info string bad position");
            return;
        };
        self.past.clear();
        for i in split + 1..words.len() {
            let Some(m) = find(&board, words[i]) else {
                println!("info string illegal move {}", words[i]);
                break;
            };
            self.past.push(board.key);
            board.make(m);
        }
        self.board = board;
    }

    fn limits(&self, words: &[&str]) -> Limits {
        let value = |name: &str| -> Option<u64> {
            let at = words.iter().position(|w| *w == name)?;
            let n = words.get(at + 1)?.parse::<i64>().ok()?;
            Some(n.max(0) as u64)
        };
        let mut out = Limits { depth: 100, nodes: u64::MAX, soft: u64::MAX, hard: u64::MAX };
        if let Some(n) = value("depth") {
            out.depth = n.clamp(1, 100) as i32;
        }
        if let Some(n) = value("nodes") {
            out.nodes = n.max(1);
        }
        if let Some(n) = value("movetime") {
            out.hard = n.saturating_sub(MARGIN).max(1);
        }
        let (clock, bonus) = if self.board.side == 0 { ("wtime", "winc") } else { ("btime", "binc") };
        if let Some(left) = value(clock) {
            let left = left.min(1 << 40).saturating_sub(MARGIN).max(1);
            let bonus = value(bonus).unwrap_or(0).min(1 << 40);
            let turns = value("movestogo").unwrap_or(24).clamp(1, 24);
            (out.soft, out.hard) = promises::budget(left, bonus, turns);
        }
        out
    }

    fn go(&mut self, words: &[&str]) {
        self.rest();
        let limits = self.limits(words);
        self.stop.store(false, Ordering::Relaxed);
        let mut search = self.idle.take().unwrap();
        search.past = self.past.clone();
        let board = self.board;
        self.busy = Some(std::thread::spawn(move || {
            let (best, _) = search.run(&board, limits);
            let legal = board.legal_moves();
            match promises::allowed(&legal.list[..legal.len], best) {
                Some(m) => println!("bestmove {}", board::show(m)),
                None => println!("bestmove 0000"),
            }
            search
        }));
    }

    fn option(&mut self, words: &[&str]) {
        let value = words.last().unwrap_or(&"");
        if words.get(2) == Some(&"Hash") {
            if let Ok(megabytes) = value.parse::<usize>() {
                self.rest().resize(megabytes.clamp(1, 4096));
            }
        }
    }
}

fn bench() {
    let fens = [
        START,
        "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        "r4rk1/1pp1qppp/p1np1n2/2b1p1B1/2B1P1b1/P1NP1N2/1PP1QPPP/R4RK1 w - - 0 10",
        "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1",
        "r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N2N2/PP2BPPP/R1BQ1RK1 w - - 0 9",
    ];
    let mut search = Search::new(16, Arc::new(AtomicBool::new(false)));
    search.quiet = true;
    let (mut nodes, mut ms) = (0, 0);
    for fen in fens {
        let board = Board::from_fen(fen).unwrap();
        search.run(&board, Limits { depth: 12, nodes: u64::MAX, soft: u64::MAX, hard: u64::MAX });
        nodes += search.nodes;
        ms += search.elapsed();
    }
    println!("{} nodes {} nps", nodes, nodes * 1000 / ms.max(1));
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 && args[1] == "bench" {
        bench();
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let mut engine = Engine {
        board: Board::from_fen(START).unwrap(),
        past: Vec::new(),
        stop: stop.clone(),
        idle: Some(Search::new(16, stop)),
        busy: None,
    };
    let mut line = String::new();
    loop {
        line.clear();
        if std::io::stdin().lock().read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let words: Vec<&str> = line.split_ascii_whitespace().collect();
        match words.first().copied().unwrap_or("") {
            "uci" => {
                println!("id name Diamondback 0.1\nid author Vario");
                println!("option name Hash type spin default 16 min 1 max 4096\nuciok");
            }
            "isready" => println!("readyok"),
            "ucinewgame" => engine.rest().clear(),
            "position" => engine.position(&words),
            "go" => engine.go(&words),
            "setoption" => engine.option(&words),
            "stop" => {
                engine.rest();
            }
            "perft" => {
                let depth = words.get(1).and_then(|w| w.parse().ok()).unwrap_or(1);
                println!("{}", board::perft(&engine.board, depth));
            }
            "eval" => println!("{}", eval::evaluate(&engine.board)),
            "quit" => break,
            _ => {}
        }
    }
    engine.rest();
}
