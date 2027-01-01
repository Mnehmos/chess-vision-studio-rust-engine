//! A chess engine that speaks UCI.

mod attacks;
mod chess;
mod movegen;
mod net;
mod position;
mod prior;
mod search;
mod see;
mod terms;
mod weights;

use chess::{castle, rank_of, Color, Move, MoveFlag, Piece};
use movegen::generate_legal_list;
use net::{Net, Views};
use position::{Position, STARTPOS_FEN};
use search::{Limits, Search};
use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

/// Time kept back for the message to arrive.
const MARGIN: u64 = 15;
const HASH: usize = 64;

struct Engine {
    board: Position,
    net: Option<Arc<Net>>,
    hash: usize,
    threads: usize,
    stop: Arc<AtomicBool>,
    idle: Option<Search>,
    busy: Option<JoinHandle<Search>>,
}

fn read_net(path: &str) -> Option<Arc<Net>> {
    let raw = std::fs::read(path).ok()?;
    Some(Arc::new(Net::parse(&raw)?))
}

/// The net is a file of its own, next to the program.
fn find_net() -> Option<Arc<Net>> {
    let program = std::env::args().next()?;
    let folder = program.rfind('/').map_or("", |i| &program[..i + 1]);
    read_net(&format!("{folder}net.bin"))
}

impl Engine {
    fn new() -> Engine {
        let stop = Arc::new(AtomicBool::new(false));
        let net = find_net();
        Engine {
            board: Position::startpos(),
            net: net.clone(),
            hash: HASH,
            threads: 1,
            stop: stop.clone(),
            idle: Some(Search::new(HASH, net, stop)),
            busy: None,
        }
    }

    /// Waits for the search to end, and takes back its memory.
    fn rest(&mut self) {
        if let Some(thread) = self.busy.take() {
            self.stop.store(true, Ordering::Relaxed);
            self.idle = Some(thread.join().unwrap());
        }
    }

    fn renew(&mut self) {
        self.rest();
        self.idle = None;
        let mut search = Search::new(self.hash, self.net.clone(), self.stop.clone());
        search.set_threads(self.threads);
        self.idle = Some(search);
    }

    fn position(&mut self, words: &[&str]) {
        self.rest();
        let split = words.iter().position(|w| *w == "moves").unwrap_or(words.len());
        let fen = if words.get(1) == Some(&"fen") { words[2..split].join(" ") } else { String::from(STARTPOS_FEN) };
        let mut board = match Position::from_fen(&fen) {
            Ok(board) => board,
            Err(why) => {
                println!("info string {why}");
                return;
            }
        };
        for i in split + 1..words.len() {
            let legal = generate_legal_list(&mut board);
            let Some(&m) = legal.as_slice().iter().find(|m| m.to_uci() == words[i]) else {
                println!("info string illegal move {}", words[i]);
                break;
            };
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
        let mut out = Limits { depth: 100, nodes: u64::MAX, soft_ms: None, hard_ms: None };
        if let Some(n) = value("depth") {
            out.depth = n.clamp(1, 100) as i32;
        }
        if let Some(n) = value("nodes") {
            out.nodes = n.max(1);
            return out;
        }
        if let Some(n) = value("movetime") {
            out.hard_ms = Some(n.saturating_sub(MARGIN).max(1));
        }
        let white = self.board.stm == Color::White;
        let (clock, bonus) = if white { ("wtime", "winc") } else { ("btime", "binc") };
        if let Some(left) = value(clock) {
            let left = left.min(1 << 40).saturating_sub(MARGIN).max(1);
            let bonus = value(bonus).unwrap_or(0).min(1 << 40);
            let turns = value("movestogo").unwrap_or(22).clamp(1, 22);
            let (soft, hard) = promises::budget(left, bonus, turns);
            (out.soft_ms, out.hard_ms) = (Some(soft), Some(hard));
        }
        out
    }

    fn go(&mut self, words: &[&str]) {
        self.rest();
        let limits = self.limits(words);
        self.stop.store(false, Ordering::Relaxed);
        let mut search = self.idle.take().unwrap();
        search.talks = true;
        let mut board = self.board.clone();
        self.busy = Some(std::thread::spawn(move || {
            let best = search.search(&mut board, limits);
            let legal: Vec<u16> =
                generate_legal_list(&mut board).as_slice().iter().map(|&m| search::pack(Some(m))).collect();
            match promises::allowed(&legal, search::pack(best)).and_then(search::unpack) {
                Some(m) => println!("bestmove {}", m.to_uci()),
                None => println!("bestmove 0000"),
            }
            search
        }));
    }

    fn option(&mut self, words: &[&str]) {
        let value = words.last().copied().unwrap_or("");
        match words.get(2).copied().unwrap_or("") {
            "Hash" => self.hash = value.parse().unwrap_or(HASH).clamp(1, 4096),
            "Threads" => self.threads = value.parse().unwrap_or(1).clamp(1, 64),
            "Net" => {
                self.net = if value == "none" { None } else { read_net(value) };
                if value != "none" && self.net.is_none() {
                    println!("info string cannot read the net {value}");
                }
            }
            _ => return,
        }
        self.renew();
    }

    /// The evaluation from the side to move.
    fn eval(&self) -> i32 {
        let own = |white: i32| if self.board.stm == Color::White { white } else { -white };
        match &self.net {
            None => own(terms::Evaluator::default().white(&self.board)),
            Some(net) => {
                let reach = terms::reach(&self.board);
                own(terms::Evaluator::default().white_for_net(&self.board))
                    + Views::new(net, 0).evaluate(net, &self.board, reach, 0)
            }
        }
    }
}

fn perft(board: &mut Position, depth: u32) -> u64 {
    let moves = generate_legal_list(board);
    if depth <= 1 {
        return if depth == 0 { 1 } else { moves.len() as u64 };
    }
    let mut total = 0;
    for &m in moves.as_slice() {
        board.make(m);
        total += perft(board, depth - 1);
        board.unmake();
    }
    total
}

fn bench() {
    let fens = [
        STARTPOS_FEN,
        "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        "r4rk1/1pp1qppp/p1np1n2/2b1p1B1/2B1P1b1/P1NP1N2/1PP1QPPP/R4RK1 w - - 0 10",
        "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1",
        "r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N2N2/PP2BPPP/R1BQ1RK1 w - - 0 9",
    ];
    let mut search = Search::new(16, find_net(), Arc::new(AtomicBool::new(false)));
    let mut nodes = 0;
    let started = std::time::Instant::now();
    for fen in fens {
        let mut board = Position::from_fen(fen).unwrap();
        search.search(&mut board, Limits { depth: 15, nodes: u64::MAX, soft_ms: None, hard_ms: None });
        nodes += search.nodes;
    }
    let ms = started.elapsed().as_millis() as u64;
    println!("{} nodes {} nps", nodes, nodes * 1000 / ms.max(1));
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("bench") {
        bench();
        return;
    }
    let mut engine = Engine::new();
    let mut line = String::new();
    loop {
        line.clear();
        if std::io::stdin().lock().read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let words: Vec<&str> = line.split_ascii_whitespace().collect();
        match words.first().copied().unwrap_or("") {
            "uci" => {
                println!("id name Diamondback 0.2\nid author Vario");
                println!("option name Hash type spin default {HASH} min 1 max 4096");
                println!("option name Threads type spin default 1 min 1 max 64");
                println!("option name Net type string default net.bin");
                if engine.net.is_none() {
                    println!("info string no net.bin next to the program: playing without it");
                }
                println!("uciok");
            }
            "isready" => println!("readyok"),
            "ucinewgame" => engine.renew(),
            "position" => engine.position(&words),
            "go" => engine.go(&words),
            "setoption" => engine.option(&words),
            "stop" => engine.rest(),
            "perft" => {
                let depth = words.get(1).and_then(|w| w.parse().ok()).unwrap_or(1);
                println!("{}", perft(&mut engine.board.clone(), depth));
            }
            "eval" => println!("{}", engine.eval()),
            "quit" => break,
            _ => {}
        }
    }
    engine.rest();
}
