//! Board state, FEN parsing, and make/unmake. Bitboards are maintained
//! incrementally. make/unmake is exact (an undo stack records the captured piece
//! and the prior castling/ep/halfmove state), which is what perft validates.
//! A Zobrist hash is maintained incrementally (piece-square keys xored in
//! set/clear_piece; stm/castling/ep deltas applied in make; unmake restores the
//! recorded prior hash) — the transposition-table key for the search.
use crate::{castle, Color, Move, MoveFlag, Piece};

struct Zobrist {
    piece_sq: [[[u64; 64]; 6]; 2],
    stm_black: u64,
    castling: [u64; 16],
    ep_file: [u64; 8],
}

const fn build_zobrist() -> Zobrist {
    // splitmix64 from a fixed seed → deterministic keys.
    const fn next(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut z = Zobrist { piece_sq: [[[0; 64]; 6]; 2], stm_black: 0, castling: [0; 16], ep_file: [0; 8] };
    let mut i = 0;
    while i < 2 * 6 * 64 {
        z.piece_sq[i / 384][i / 64 % 6][i % 64] = next(&mut state);
        i += 1;
    }
    z.stm_black = next(&mut state);
    i = 0;
    while i < 16 {
        z.castling[i] = next(&mut state);
        i += 1;
    }
    i = 0;
    while i < 8 {
        z.ep_file[i] = next(&mut state);
        i += 1;
    }
    z
}

static ZOBRIST: Zobrist = build_zobrist();

#[inline(always)]
fn zobrist() -> &'static Zobrist {
    &ZOBRIST
}

#[inline]
fn ep_key(ep: Option<u8>) -> u64 {
    match ep {
        Some(sq) => zobrist().ep_file[(sq & 7) as usize],
        None => 0,
    }
}

#[derive(Clone)]
struct Undo {
    mv: Move,
    captured: Option<Piece>,
    prev_castling: u8,
    prev_ep: Option<u8>,
    prev_halfmove: u16,
    prev_hash: u64,
}

#[derive(Clone)]
pub struct Position {
    /// pieces[color][piece] bitboards.
    pub pieces: [[u64; 6]; 2],
    /// occupancy per color.
    pub occ: [u64; 2],
    /// all occupied squares.
    pub all: u64,
    /// color * 8 + piece on each square, or `EMPTY`.
    board: [u8; 64],
    pub stm: Color,
    pub castling: u8,
    pub ep: Option<u8>,
    pub halfmove: u16,
    pub fullmove: u16,
    /// Zobrist hash of (pieces, stm, castling, ep-file).
    pub hash: u64,
    /// Zobrist keys of the pawns alone, and of each side's other pieces.
    pub pawn_key: u64,
    pub piece_key: [u64; 2],
    history: Vec<Undo>,
}

const EMPTY: u8 = 0xFF;

pub const STARTPOS_FEN: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

impl Position {
    pub fn startpos() -> Position {
        Position::from_fen(STARTPOS_FEN).unwrap()
    }

    pub fn from_fen(fen: &str) -> Result<Position, String> {
        let mut pos = Position {
            pieces: [[0; 6]; 2],
            occ: [0; 2],
            all: 0,
            board: [EMPTY; 64],
            stm: Color::White,
            castling: 0,
            ep: None,
            halfmove: 0,
            fullmove: 1,
            hash: 0,
            pawn_key: 0,
            piece_key: [0; 2],
            history: Vec::with_capacity(64),
        };
        let parts: Vec<&str> = fen.split_whitespace().collect();
        if parts.len() < 4 {
            return Err(format!("FEN needs ≥4 fields: {fen}"));
        }
        // Board: FEN lists rank 8 first, files a→h.
        let mut rank: i32 = 7;
        for row in parts[0].split('/') {
            let mut file: i32 = 0;
            for ch in row.chars() {
                if let Some(d) = ch.to_digit(10) {
                    file += d as i32;
                } else {
                    let (color, piece) = parse_piece(ch).ok_or(format!("bad piece '{ch}'"))?;
                    if !(0..8).contains(&file) || !(0..8).contains(&rank) {
                        return Err(format!("FEN out of range at '{ch}'"));
                    }
                    pos.set_piece(color, piece, (rank * 8 + file) as u8);
                    file += 1;
                }
            }
            rank -= 1;
        }
        pos.stm = match parts[1] {
            "w" => Color::White,
            "b" => Color::Black,
            s => return Err(format!("bad stm '{s}'")),
        };
        for ch in parts[2].chars() {
            match ch {
                'K' => pos.castling |= castle::WK,
                'Q' => pos.castling |= castle::WQ,
                'k' => pos.castling |= castle::BK,
                'q' => pos.castling |= castle::BQ,
                '-' => {}
                _ => return Err(format!("bad castling '{ch}'")),
            }
        }
        pos.ep = if parts[3] == "-" {
            None
        } else {
            Some(parse_square(parts[3]).ok_or(format!("bad ep '{}'", parts[3]))?)
        };
        if let Some(h) = parts.get(4) {
            pos.halfmove = h.parse().unwrap_or(0);
        }
        if let Some(f) = parts.get(5) {
            pos.fullmove = f.parse().unwrap_or(1);
        }
        // Finalize the Zobrist hash (piece keys were xored by set_piece during parse).
        if pos.stm == Color::Black {
            pos.hash ^= zobrist().stm_black;
        }
        pos.hash ^= zobrist().castling[pos.castling as usize];
        pos.hash ^= ep_key(pos.ep);
        // Reject structurally illegal positions instead of letting search
        // capture a king later (pseudo movegen panics on an empty king board).
        for color in [Color::White, Color::Black] {
            if pos.pieces[color.index()][Piece::King.index()].count_ones() != 1 {
                return Err(format!("illegal FEN: {color:?} must have exactly one king"));
            }
        }
        let idle = pos.stm.flip();
        let idle_king = pos.pieces[idle.index()][Piece::King.index()].trailing_zeros() as u8;
        if crate::attacks::attackers_of(&pos.pieces, idle_king, pos.stm, pos.all) != 0 {
            return Err(format!(
                "illegal FEN: {idle:?} is in check but {:?} is to move",
                pos.stm
            ));
        }
        // A pawn on rank 1/8 shifts out of the board in movegen's push
        // arithmetic (`from ± 8` wraps; `1 << sq` masks to a wrong square) and
        // silently corrupts bitboards in a release build.
        const BACK_RANKS: u64 = 0xFF00000000000000 | 0x00000000000000FF;
        for color in [Color::White, Color::Black] {
            if pos.pieces[color.index()][Piece::Pawn.index()] & BACK_RANKS != 0 {
                return Err(format!("illegal FEN: {color:?} pawn on rank 1/8"));
            }
        }
        // Every castling right implies its home king and rook on the start
        // squares. Without this check gen_castling trusts the right and
        // make()'s rook hop fabricates a rook on an empty board (set_piece
        // on a square with no captured piece), permanently corrupting state.
        let home = |sq: u8, c: Color, p: Piece| pos.piece_at(sq) == Some((c, p));
        if pos.castling & castle::WK != 0
            && !(home(4, Color::White, Piece::King) && home(7, Color::White, Piece::Rook))
        {
            return Err("illegal FEN: 'K' right without White K e1 + R h1".into());
        }
        if pos.castling & castle::WQ != 0
            && !(home(4, Color::White, Piece::King) && home(0, Color::White, Piece::Rook))
        {
            return Err("illegal FEN: 'Q' right without White K e1 + R a1".into());
        }
        if pos.castling & castle::BK != 0
            && !(home(60, Color::Black, Piece::King) && home(63, Color::Black, Piece::Rook))
        {
            return Err("illegal FEN: 'k' right without Black k e8 + r h8".into());
        }
        if pos.castling & castle::BQ != 0
            && !(home(60, Color::Black, Piece::King) && home(56, Color::Black, Piece::Rook))
        {
            return Err("illegal FEN: 'q' right without Black k e8 + r a8".into());
        }
        Ok(pos)
    }

    /// Build a position by replaying UCI moves from an initial FEN, preserving
    /// the make-history needed for repetition detection at the search root.
    pub fn from_fen_with_uci_history(fen: &str, moves: &[String]) -> Result<Position, String> {
        let mut pos = Position::from_fen(fen)?;
        for (i, uci) in moves.iter().enumerate() {
            let legal = crate::movegen::generate_legal(&mut pos);
            let mv = legal
                .iter()
                .copied()
                .find(|mv| mv.to_uci() == *uci)
                .ok_or_else(|| format!("illegal history move {uci} at ply {}", i + 1))?;
            pos.make(mv);
        }
        Ok(pos)
    }

    /// Serialize to a FEN string (inverse of `from_fen`).
    pub fn to_fen(&self) -> String {
        let mut board = String::with_capacity(80);
        for rank in (0..8).rev() {
            let mut empty = 0;
            for file in 0..8 {
                let sq = (rank * 8 + file) as u8;
                match self.piece_at(sq) {
                    Some((color, piece)) => {
                        if empty > 0 {
                            board.push(char::from_digit(empty, 10).unwrap());
                            empty = 0;
                        }
                        let ch = match piece {
                            Piece::Pawn => 'p',
                            Piece::Knight => 'n',
                            Piece::Bishop => 'b',
                            Piece::Rook => 'r',
                            Piece::Queen => 'q',
                            Piece::King => 'k',
                        };
                        board.push(if color == Color::White {
                            ch.to_ascii_uppercase()
                        } else {
                            ch
                        });
                    }
                    None => empty += 1,
                }
            }
            if empty > 0 {
                board.push(char::from_digit(empty, 10).unwrap());
            }
            if rank > 0 {
                board.push('/');
            }
        }
        let mut castling = String::new();
        if self.castling & castle::WK != 0 {
            castling.push('K');
        }
        if self.castling & castle::WQ != 0 {
            castling.push('Q');
        }
        if self.castling & castle::BK != 0 {
            castling.push('k');
        }
        if self.castling & castle::BQ != 0 {
            castling.push('q');
        }
        if castling.is_empty() {
            castling.push('-');
        }
        let ep = match self.ep {
            Some(sq) => format!("{}{}", (b'a' + (sq & 7)) as char, (sq >> 3) + 1),
            None => "-".into(),
        };
        format!(
            "{board} {} {castling} {ep} {} {}",
            if self.stm == Color::White { 'w' } else { 'b' },
            self.halfmove,
            self.fullmove
        )
    }

    #[inline]
    pub fn king_sq(&self, color: Color) -> u8 {
        self.pieces[color.index()][Piece::King.index()].trailing_zeros() as u8
    }

    #[inline(always)]
    fn toggle_keys(&mut self, color: Color, piece: Piece, sq: u8) {
        let key = zobrist().piece_sq[color.index()][piece.index()][(sq & 63) as usize];
        self.hash ^= key;
        if piece == Piece::Pawn {
            self.pawn_key ^= key;
        } else {
            self.piece_key[color.index()] ^= key;
        }
    }

    #[inline]
    fn set_piece(&mut self, color: Color, piece: Piece, sq: u8) {
        let b = 1u64 << sq;
        self.pieces[color.index()][piece.index()] |= b;
        self.occ[color.index()] |= b;
        self.all |= b;
        self.board[(sq & 63) as usize] = (color.index() * 8 + piece.index()) as u8;
        self.toggle_keys(color, piece, sq);
    }
    #[inline]
    fn clear_piece(&mut self, color: Color, piece: Piece, sq: u8) {
        let b = !(1u64 << sq);
        self.pieces[color.index()][piece.index()] &= b;
        self.occ[color.index()] &= b;
        self.all &= b;
        self.board[(sq & 63) as usize] = EMPTY;
        self.toggle_keys(color, piece, sq);
    }
    #[inline]
    fn move_piece(&mut self, color: Color, piece: Piece, from: u8, to: u8) {
        self.clear_piece(color, piece, from);
        self.set_piece(color, piece, to);
    }
    #[inline]
    fn piece_at_color(&self, color: Color, sq: u8) -> Option<Piece> {
        self.piece_at(sq).filter(|&(c, _)| c == color).map(|(_, p)| p)
    }

    /// The (color, piece) on `sq`, or None if empty.
    #[inline(always)]
    pub fn piece_at(&self, sq: u8) -> Option<(Color, Piece)> {
        let v = self.board[(sq & 63) as usize];
        // The occupancy decides: the facts code lifts pieces off `pieces`/`occ`/`all` directly.
        if self.all & (1u64 << (sq & 63)) == 0 {
            return None;
        }
        let color = if v < 8 { Color::White } else { Color::Black };
        Some((color, Piece::ALL[(v & 7) as usize]))
    }
    /// color * 8 + piece on each square, or 255.
    #[inline]
    pub(crate) fn squares(&self) -> &[u8; 64] {
        &self.board
    }
    #[inline]
    fn clear_castle_for_square(&mut self, sq: u8) {
        // Any move FROM or TO a corner clears that corner's castling right
        // (covers a rook leaving home AND a rook being captured at home).
        match sq {
            0 => self.castling &= !castle::WQ,
            7 => self.castling &= !castle::WK,
            56 => self.castling &= !castle::BQ,
            63 => self.castling &= !castle::BK,
            _ => {}
        }
    }

    /// True when the current position already occurred earlier in the
    /// make/unmake history (same Zobrist hash, which includes side-to-move,
    /// castling and ep-file). Only the reversible window matters: nothing
    /// before the last pawn move/capture (halfmove reset) can repeat. One
    /// prior occurrence is enough for the search to treat the node as a draw
    /// — the IUBKTvjF lesson: an engine with no repetition knowledge checked
    /// forever in a two-piece-up position and drew by threefold.
    pub fn is_repetition(&self) -> bool {
        let window = self.halfmove as usize;
        self.history
            .iter()
            .rev()
            .take(window)
            .any(|u| u.prev_hash == self.hash)
    }

    pub fn make(&mut self, mv: Move) {
        let us = self.stm;
        let them = us.flip();
        let from = mv.from;
        let to = mv.to;
        let moving = self
            .piece_at_color(us, from)
            .expect("make: no piece on from");
        let mut captured: Option<Piece> = None;
        let prev_castling = self.castling;
        let prev_ep = self.ep;
        let prev_halfmove = self.halfmove;
        let prev_hash = self.hash;
        self.ep = None;

        match mv.flag {
            MoveFlag::Quiet => self.move_piece(us, moving, from, to),
            MoveFlag::DoublePush => {
                self.move_piece(us, Piece::Pawn, from, to);
                self.ep = Some(if us == Color::White { to - 8 } else { to + 8 });
            }
            MoveFlag::Capture => {
                let cap = self
                    .piece_at_color(them, to)
                    .expect("make: capture on empty");
                self.clear_piece(them, cap, to);
                captured = Some(cap);
                self.move_piece(us, moving, from, to);
            }
            MoveFlag::EnPassant => {
                self.move_piece(us, Piece::Pawn, from, to);
                let capsq = if us == Color::White { to - 8 } else { to + 8 };
                self.clear_piece(them, Piece::Pawn, capsq);
                captured = Some(Piece::Pawn);
            }
            MoveFlag::KingCastle => {
                self.move_piece(us, Piece::King, from, to);
                let (rf, rt) = if us == Color::White { (7, 5) } else { (63, 61) };
                self.move_piece(us, Piece::Rook, rf, rt);
            }
            MoveFlag::QueenCastle => {
                self.move_piece(us, Piece::King, from, to);
                let (rf, rt) = if us == Color::White { (0, 3) } else { (56, 59) };
                self.move_piece(us, Piece::Rook, rf, rt);
            }
            _ => {
                // Promotion (with or without capture).
                self.clear_piece(us, Piece::Pawn, from);
                if mv.flag.is_capture() {
                    let cap = self
                        .piece_at_color(them, to)
                        .expect("make: promo-cap on empty");
                    self.clear_piece(them, cap, to);
                    captured = Some(cap);
                }
                self.set_piece(us, mv.flag.promo_piece().unwrap(), to);
            }
        }

        // Castling rights.
        if moving == Piece::King {
            let mask = if us == Color::White {
                castle::WK | castle::WQ
            } else {
                castle::BK | castle::BQ
            };
            self.castling &= !mask;
        }
        self.clear_castle_for_square(from);
        self.clear_castle_for_square(to);

        self.halfmove =
            if moving == Piece::Pawn || captured.is_some() || mv.flag.promo_piece().is_some() {
                0
            } else {
                self.halfmove + 1
            };
        if us == Color::Black {
            self.fullmove += 1;
        }
        self.stm = them;
        // Hash deltas for the non-piece state (piece keys already xored by
        // set/clear/move_piece during the mutations above).
        let z = zobrist();
        self.hash ^= z.stm_black;
        self.hash ^= z.castling[prev_castling as usize] ^ z.castling[self.castling as usize];
        self.hash ^= ep_key(prev_ep) ^ ep_key(self.ep);
        self.history.push(Undo {
            mv,
            captured,
            prev_castling,
            prev_ep,
            prev_halfmove,
            prev_hash,
        });
    }

    /// Null move (Search Patch 2): pass the turn without moving a piece. Only
    /// the side to move, the en-passant right, and the hash change; piece
    /// placement, castling, and the repetition history window are untouched.
    /// Returns the undo data the caller must hand back to `unmake_null`.
    pub fn make_null(&mut self) -> (Option<u8>, u64, u16) {
        let undo = (self.ep, self.hash, self.halfmove);
        let z = zobrist();
        self.hash ^= z.stm_black;
        self.hash ^= ep_key(self.ep);
        self.ep = None;
        self.halfmove += 1; // a passed turn makes no progress toward anything
        self.stm = self.stm.flip();
        undo
    }

    pub fn unmake_null(&mut self, undo: (Option<u8>, u64, u16)) {
        self.stm = self.stm.flip();
        self.ep = undo.0;
        self.hash = undo.1;
        self.halfmove = undo.2;
    }

    pub fn unmake(&mut self) {
        let undo = self.history.pop().expect("unmake: empty history");
        let mv = undo.mv;
        let us = self.stm.flip(); // the side that moved
        let them = us.flip();
        let from = mv.from;
        let to = mv.to;

        match mv.flag {
            MoveFlag::Quiet | MoveFlag::DoublePush => {
                let moving = self.piece_at_color(us, to).expect("unmake: nothing on to");
                self.move_piece(us, moving, to, from);
            }
            MoveFlag::Capture => {
                let moving = self.piece_at_color(us, to).expect("unmake: nothing on to");
                self.move_piece(us, moving, to, from);
                self.set_piece(them, undo.captured.expect("unmake: missing captured"), to);
            }
            MoveFlag::EnPassant => {
                self.move_piece(us, Piece::Pawn, to, from);
                let capsq = if us == Color::White { to - 8 } else { to + 8 };
                self.set_piece(them, Piece::Pawn, capsq);
            }
            MoveFlag::KingCastle => {
                self.move_piece(us, Piece::King, to, from);
                let (rf, rt) = if us == Color::White { (7, 5) } else { (63, 61) };
                self.move_piece(us, Piece::Rook, rt, rf);
            }
            MoveFlag::QueenCastle => {
                self.move_piece(us, Piece::King, to, from);
                let (rf, rt) = if us == Color::White { (0, 3) } else { (56, 59) };
                self.move_piece(us, Piece::Rook, rt, rf);
            }
            _ => {
                // Promotion: remove the promoted piece, restore the pawn.
                self.clear_piece(us, mv.flag.promo_piece().unwrap(), to);
                self.set_piece(us, Piece::Pawn, from);
                if mv.flag.is_capture() {
                    self.set_piece(them, undo.captured.expect("unmake: missing promo-cap"), to);
                }
            }
        }

        if us == Color::Black {
            self.fullmove -= 1;
        }
        self.stm = us;
        self.castling = undo.prev_castling;
        self.ep = undo.prev_ep;
        self.halfmove = undo.prev_halfmove;
        // Restoring the recorded hash wipes out the piece-key xors applied during
        // the restore moves above — exact by construction.
        self.hash = undo.prev_hash;
    }
}

fn parse_piece(ch: char) -> Option<(Color, Piece)> {
    let color = if ch.is_ascii_uppercase() {
        Color::White
    } else {
        Color::Black
    };
    let piece = match ch.to_ascii_lowercase() {
        'p' => Piece::Pawn,
        'n' => Piece::Knight,
        'b' => Piece::Bishop,
        'r' => Piece::Rook,
        'q' => Piece::Queen,
        'k' => Piece::King,
        _ => return None,
    };
    Some((color, piece))
}

fn parse_square(s: &str) -> Option<u8> {
    let b = s.as_bytes();
    if b.len() != 2 {
        return None;
    }
    let file = b[0].checked_sub(b'a')?;
    let rank = b[1].checked_sub(b'1')?;
    if file > 7 || rank > 7 {
        return None;
    }
    Some(rank * 8 + file)
}
