//! The position: making moves, generating them, and FEN.

use crate::bits;

pub const PAWN: usize = 0;
pub const KNIGHT: usize = 1;
pub const BISHOP: usize = 2;
pub const ROOK: usize = 3;
pub const QUEEN: usize = 4;
pub const KING: usize = 5;
pub const EMPTY: u8 = 12;
pub const NO_SQUARE: usize = 64;

/// from | to << 6 | kind << 12
pub type Move = u16;
pub const QUIET: u16 = 0;
pub const DOUBLE: u16 = 1;
pub const CASTLE: u16 = 2;
pub const CAPTURE: u16 = 4;
pub const EN_PASSANT: u16 = 5;
pub const PROMOTE: u16 = 8;

pub fn from(m: Move) -> usize {
    (m & 63) as usize
}
pub fn to(m: Move) -> usize {
    ((m >> 6) & 63) as usize
}
pub fn kind(m: Move) -> u16 {
    m >> 12
}
pub fn is_noisy(m: Move) -> bool {
    kind(m) & 4 != 0 || kind(m) >= 11
}
/// The piece that a promotion gives.
pub fn promoted(m: Move) -> usize {
    (kind(m) & 3) as usize + KNIGHT
}
fn encode(from: usize, to: usize, kind: u16) -> Move {
    from as u16 | (to as u16) << 6 | kind << 12
}

pub struct Moves {
    pub list: [Move; 256],
    pub len: usize,
}

impl Moves {
    pub fn new() -> Moves {
        Moves { list: [0; 256], len: 0 }
    }
    fn push(&mut self, m: Move) {
        if self.len < 256 {
            self.list[self.len] = m;
            self.len += 1;
        }
    }
    fn add(&mut self, from: usize, mut targets: u64, kind: u16) {
        while targets != 0 {
            self.push(encode(from, bits::lsb(targets), kind));
            targets &= targets - 1;
        }
    }
}

const fn mix(seed: u64) -> u64 {
    let mut z = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

const fn keys() -> [[u64; 64]; 13] {
    let mut out = [[0u64; 64]; 13];
    let mut p = 0;
    while p < 13 {
        let mut sq = 0;
        while sq < 64 {
            out[p][sq] = mix((p * 64 + sq + 1) as u64);
            sq += 1;
        }
        p += 1;
    }
    out
}

/// A key for each piece and square. Row 12 has those of the side, castling and en passant.
static KEYS: [[u64; 64]; 13] = keys();

const fn castling_masks() -> [u8; 64] {
    let mut out = [15u8; 64];
    out[0] = 13;
    out[4] = 12;
    out[7] = 14;
    out[56] = 7;
    out[60] = 3;
    out[63] = 11;
    out
}
static KEEPS: [u8; 64] = castling_masks();

#[derive(Clone, Copy)]
pub struct Board {
    pub pieces: [u64; 6],
    pub sides: [u64; 2],
    pub at: [u8; 64],
    pub side: usize,
    /// 1 and 2 are White's king and queen side, 4 and 8 are Black's.
    pub castling: u8,
    pub en_passant: usize,
    pub quiet_plies: u32,
    pub key: u64,
    pub pawn_key: u64,
}

impl Board {
    pub fn empty() -> Board {
        Board {
            pieces: [0; 6],
            sides: [0; 2],
            at: [EMPTY; 64],
            side: 0,
            castling: 0,
            en_passant: NO_SQUARE,
            quiet_plies: 0,
            key: 0,
            pawn_key: 0,
        }
    }

    pub fn of(&self, side: usize, piece: usize) -> u64 {
        self.sides[side] & self.pieces[piece]
    }
    pub fn occupied(&self) -> u64 {
        self.sides[0] | self.sides[1]
    }
    pub fn king(&self, side: usize) -> usize {
        bits::lsb(self.of(side, KING)) & 63
    }
    /// 0 to 5, or 6 for an empty square.
    pub fn piece_at(&self, sq: usize) -> usize {
        let p = self.at[sq] as usize;
        if p == 12 { 6 } else { p % 6 }
    }
    pub fn has_pieces(&self, side: usize) -> bool {
        self.sides[side] & !(self.pieces[PAWN] | self.pieces[KING]) != 0
    }

    fn flip(&mut self, side: usize, piece: usize, sq: usize) {
        let bit = 1u64 << sq;
        self.pieces[piece] ^= bit;
        self.sides[side] ^= bit;
        let key = KEYS[side * 6 + piece][sq];
        self.key ^= key;
        if piece == PAWN {
            self.pawn_key ^= key;
        }
    }
    pub fn put(&mut self, side: usize, piece: usize, sq: usize) {
        self.flip(side, piece, sq);
        self.at[sq] = (side * 6 + piece) as u8;
    }
    fn take(&mut self, side: usize, piece: usize, sq: usize) {
        self.flip(side, piece, sq);
        self.at[sq] = EMPTY;
    }

    pub fn attackers(&self, sq: usize, occupied: u64) -> u64 {
        let p = &self.pieces;
        (bits::pawn(1, sq) & self.of(0, PAWN))
            | (bits::pawn(0, sq) & self.of(1, PAWN))
            | (bits::knight(sq) & p[KNIGHT])
            | (bits::king(sq) & p[KING])
            | (bits::bishop(sq, occupied) & (p[BISHOP] | p[QUEEN]))
            | (bits::rook(sq, occupied) & (p[ROOK] | p[QUEEN]))
    }
    pub fn is_attacked(&self, sq: usize, by: usize) -> bool {
        self.attackers(sq, self.occupied()) & self.sides[by] != 0
    }
    pub fn in_check(&self) -> bool {
        self.is_attacked(self.king(self.side), self.side ^ 1)
    }

    fn set_en_passant(&mut self, sq: usize) {
        if self.en_passant < 64 {
            self.key ^= KEYS[12][16 + self.en_passant % 8];
        }
        self.en_passant = sq;
        if sq < 64 {
            self.key ^= KEYS[12][16 + sq % 8];
        }
    }
    fn set_castling(&mut self, rights: u8) {
        self.key ^= KEYS[12][self.castling as usize] ^ KEYS[12][rights as usize];
        self.castling = rights;
    }
    fn pass(&mut self) {
        self.side ^= 1;
        self.key ^= KEYS[12][63];
    }

    /// Makes a pseudo-legal move. False if it leaves the king in check.
    pub fn make(&mut self, m: Move) -> bool {
        let (us, them) = (self.side, self.side ^ 1);
        let (src, dst, kind) = (from(m), to(m), kind(m));
        let piece = self.piece_at(src) % 6;
        self.quiet_plies += 1;
        if kind == EN_PASSANT {
            self.take(them, PAWN, dst ^ 8);
        } else if kind & 4 != 0 {
            let victim = self.piece_at(dst) % 6;
            self.take(them, victim, dst);
            self.quiet_plies = 0;
        }
        self.take(us, piece, src);
        self.put(us, if kind >= PROMOTE { promoted(m) } else { piece }, dst);
        if piece == PAWN {
            self.quiet_plies = 0;
        }
        if kind == CASTLE {
            let (a, b) = if dst > src { (dst + 1, dst - 1) } else { (dst - 2, dst + 1) };
            self.take(us, ROOK, a);
            self.put(us, ROOK, b);
        }
        let middle = (src + dst) / 2;
        let can_take = kind == DOUBLE && bits::pawn(us, middle) & self.of(them, PAWN) != 0;
        self.set_en_passant(if can_take { middle } else { NO_SQUARE });
        self.set_castling(self.castling & KEEPS[src] & KEEPS[dst]);
        self.pass();
        !self.is_attacked(self.king(us), them)
    }

    pub fn make_null(&mut self) {
        self.set_en_passant(NO_SQUARE);
        self.quiet_plies += 1;
        self.pass();
    }

    fn promotions(&self, moves: &mut Moves, src: usize, dst: usize, kind: u16, noisy: bool) {
        if noisy {
            moves.push(encode(src, dst, kind | 3));
        }
        if !noisy || kind & 4 != 0 {
            moves.push(encode(src, dst, kind));
            moves.push(encode(src, dst, kind | 1));
            moves.push(encode(src, dst, kind | 2));
        }
    }

    fn pawn_moves(&self, moves: &mut Moves, noisy: bool) {
        let (us, them) = (self.side, self.side ^ 1);
        let free = !self.occupied();
        let (last, start) = if us == 0 { (7, 1) } else { (0, 6) };
        let mut pawns = self.of(us, PAWN);
        while pawns != 0 {
            let src = bits::lsb(pawns);
            pawns &= pawns - 1;
            let ahead = if us == 0 { (src + 8) & 63 } else { src.wrapping_sub(8) & 63 };
            let attacks = bits::pawn(us, src);
            if ahead / 8 == last {
                if free & (1u64 << ahead) != 0 {
                    self.promotions(moves, src, ahead, PROMOTE, noisy);
                }
                let mut hits = attacks & self.sides[them];
                while noisy && hits != 0 {
                    self.promotions(moves, src, bits::lsb(hits), PROMOTE | CAPTURE, true);
                    hits &= hits - 1;
                }
            } else if noisy {
                moves.add(src, attacks & self.sides[them], CAPTURE);
                if self.en_passant < 64 && attacks & (1u64 << self.en_passant) != 0 {
                    moves.push(encode(src, self.en_passant, EN_PASSANT));
                }
            } else if free & (1u64 << ahead) != 0 {
                moves.push(encode(src, ahead, QUIET));
                let second = if us == 0 { (ahead + 8) & 63 } else { ahead.wrapping_sub(8) & 63 };
                if src / 8 == start && free & (1u64 << second) != 0 {
                    moves.push(encode(src, second, DOUBLE));
                }
            }
        }
    }

    /// Pseudo-legal moves. The noisy ones are captures and queen promotions.
    pub fn generate(&self, moves: &mut Moves, noisy: bool) {
        let (us, them) = (self.side, self.side ^ 1);
        let occupied = self.occupied();
        let (targets, kind) = if noisy { (self.sides[them], CAPTURE) } else { (!occupied, QUIET) };
        self.pawn_moves(moves, noisy);
        let mut men = self.sides[us] & !self.pieces[PAWN];
        while men != 0 {
            let src = bits::lsb(men);
            men &= men - 1;
            moves.add(src, attacks_of(self.piece_at(src), src, occupied) & targets, kind);
        }
        if !noisy {
            self.castling_moves(moves, occupied);
        }
    }

    fn castling_moves(&self, moves: &mut Moves, occupied: u64) {
        let (us, them) = (self.side, self.side ^ 1);
        let home = us * 56;
        let rights = self.castling >> (us * 2);
        if rights & 3 == 0 || self.is_attacked(home + 4, them) {
            return;
        }
        if rights & 1 != 0 && occupied & (0x60u64 << home) == 0 && !self.is_attacked(home + 5, them) {
            moves.push(encode(home + 4, home + 6, CASTLE));
        }
        if rights & 2 != 0 && occupied & (0x0Eu64 << home) == 0 && !self.is_attacked(home + 3, them) {
            moves.push(encode(home + 4, home + 2, CASTLE));
        }
    }

    pub fn legal_moves(&self) -> Moves {
        let mut all = Moves::new();
        self.generate(&mut all, true);
        self.generate(&mut all, false);
        let mut out = Moves::new();
        for i in 0..all.len {
            let mut next = *self;
            if next.make(all.list[i]) {
                out.push(all.list[i]);
            }
        }
        out
    }

    pub fn from_fen(text: &str) -> Option<Board> {
        let mut board = Board::empty();
        let mut fields = text.split_ascii_whitespace();
        let (mut file, mut rank) = (0usize, 7usize);
        for c in fields.next()?.bytes() {
            if c == b'/' {
                if rank == 0 {
                    return None;
                }
                rank -= 1;
                file = 0;
            } else if c >= b'1' && c <= b'8' {
                file += (c - b'0') as usize;
            } else {
                let side = if c >= b'a' { 1 } else { 0 };
                let piece = match c | 32 {
                    b'p' => PAWN,
                    b'n' => KNIGHT,
                    b'b' => BISHOP,
                    b'r' => ROOK,
                    b'q' => QUEEN,
                    b'k' => KING,
                    _ => return None,
                };
                if file > 7 {
                    return None;
                }
                board.put(side, piece, rank * 8 + file);
                file += 1;
            }
        }
        if board.of(0, KING).count_ones() != 1 || board.of(1, KING).count_ones() != 1 {
            return None;
        }
        if fields.next().unwrap_or("w") == "b" {
            board.pass();
        }
        let mut rights = 0u8;
        for c in fields.next().unwrap_or("-").bytes() {
            rights |= match c {
                b'K' => 1,
                b'Q' => 2,
                b'k' => 4,
                b'q' => 8,
                _ => 0,
            };
        }
        for (right, king, rook, side) in [(1u8, 4, 7, 0), (2, 4, 0, 0), (4, 60, 63, 1), (8, 60, 56, 1)] {
            let stands = board.at[king] as usize == side * 6 + KING && board.at[rook] as usize == side * 6 + ROOK;
            if !stands {
                rights &= !right;
            }
        }
        board.set_castling(rights);
        let sq = fields.next().unwrap_or("-").as_bytes();
        if sq.len() == 2 && sq[0] >= b'a' && sq[0] <= b'h' && (sq[1] == b'3' || sq[1] == b'6') {
            let sq = (sq[0] - b'a') as usize + 8 * (sq[1] - b'1') as usize;
            let us = board.side;
            let pushed = board.of(us ^ 1, PAWN) & (1u64 << (sq ^ 8)) != 0;
            if pushed && board.at[sq] == EMPTY && bits::pawn(us ^ 1, sq) & board.of(us, PAWN) != 0 {
                board.set_en_passant(sq);
            }
        }
        board.quiet_plies = match fields.next().unwrap_or("0").parse::<u32>() {
            Ok(n) => if n > 1000 { 1000 } else { n },
            Err(_) => 0,
        };
        if board.is_attacked(board.king(board.side ^ 1), board.side) {
            return None;
        }
        Some(board)
    }
}

pub fn attacks_of(piece: usize, sq: usize, occupied: u64) -> u64 {
    match piece {
        KNIGHT => bits::knight(sq),
        BISHOP => bits::bishop(sq, occupied),
        ROOK => bits::rook(sq, occupied),
        QUEEN => bits::bishop(sq, occupied) | bits::rook(sq, occupied),
        KING => bits::king(sq),
        _ => 0,
    }
}

pub fn show(m: Move) -> String {
    let mut out = String::new();
    for sq in [from(m), to(m)] {
        out.push((b'a' + (sq % 8) as u8) as char);
        out.push((b'1' + (sq / 8) as u8) as char);
    }
    if kind(m) >= PROMOTE {
        out.push(match promoted(m) {
            KNIGHT => 'n',
            BISHOP => 'b',
            ROOK => 'r',
            _ => 'q',
        });
    }
    out
}

pub fn perft(board: &Board, depth: u32) -> u64 {
    let mut moves = Moves::new();
    board.generate(&mut moves, true);
    board.generate(&mut moves, false);
    let mut total = 0;
    for i in 0..moves.len {
        let mut next = *board;
        if next.make(moves.list[i]) {
            total += if depth <= 1 { 1 } else { perft(&next, depth - 1) };
        }
    }
    total
}
