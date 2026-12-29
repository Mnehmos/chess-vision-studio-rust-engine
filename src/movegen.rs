//! Legal move generation. Pseudo-legal moves are generated with bitboards, then
//! filtered for legality by make → "is the mover's king attacked?" → unmake. This
//! is the simplest provably-correct scheme; pin-aware legal gen can come later.
use crate::attacks::{
    bishop_attacks, is_square_attacked, king_attacks, knight_attacks, pawn_attacks, queen_attacks,
    rook_attacks,
};
use crate::{castle, rank_of, Color, Move, MoveFlag, Piece, Position};

/// Conservative fixed move-list capacity. The legal-move maximum is below this
/// in chess, and keeping search move lists on the stack avoids per-node heap
/// allocation in the hot path.
pub const MAX_MOVES: usize = 256;

/// Stack-allocated move list. The backing array is NOT zero-initialized: the
/// search creates several lists per node and `[Move; 256]` initialization wrote
/// 2KB per list (a real cost at ~1M nodes/s). Elements below `len` are always
/// initialized; `MaybeUninit` makes that an invariant of the type.
#[derive(Clone)]
pub struct MoveList {
    moves: [std::mem::MaybeUninit<Move>; MAX_MOVES],
    len: usize,
}

impl Default for MoveList {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl MoveList {
    #[inline]
    pub fn new() -> MoveList {
        MoveList {
            moves: [std::mem::MaybeUninit::uninit(); MAX_MOVES],
            len: 0,
        }
    }

    #[inline]
    pub fn push(&mut self, mv: Move) {
        debug_assert!(self.len < MAX_MOVES, "move list overflow");
        self.moves[self.len].write(mv);
        self.len += 1;
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn get(&self, index: usize) -> Move {
        debug_assert!(index < self.len);
        // SAFETY: elements below `len` are initialized by `push`.
        unsafe { self.moves[index].assume_init() }
    }

    #[inline]
    pub fn as_slice(&self) -> &[Move] {
        // SAFETY: the first `len` elements are initialized; MaybeUninit<Move>
        // has the same layout as Move and Move is a plain Copy struct.
        unsafe { std::slice::from_raw_parts(self.moves.as_ptr() as *const Move, self.len) }
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [Move] {
        // SAFETY: as `as_slice`, plus an exclusive borrow of self.
        unsafe { std::slice::from_raw_parts_mut(self.moves.as_mut_ptr() as *mut Move, self.len) }
    }

    pub fn retain<F>(&mut self, mut keep: F)
    where
        F: FnMut(&Move) -> bool,
    {
        let mut out = 0usize;
        for i in 0..self.len {
            let mv = self.get(i);
            if keep(&mv) {
                self.moves[out].write(mv);
                out += 1;
            }
        }
        self.len = out;
    }

    pub fn into_vec(self) -> Vec<Move> {
        self.as_slice().to_vec()
    }
}

trait MoveSink {
    fn push_move(&mut self, mv: Move);
}

impl MoveSink for Vec<Move> {
    #[inline]
    fn push_move(&mut self, mv: Move) {
        self.push(mv);
    }
}

impl MoveSink for MoveList {
    #[inline]
    fn push_move(&mut self, mv: Move) {
        self.push(mv);
    }
}

#[inline]
fn pop_lsb(b: &mut u64) -> u8 {
    let s = b.trailing_zeros() as u8;
    *b &= *b - 1;
    s
}

#[inline]
fn add_quiet_or_cap<S: MoveSink>(moves: &mut S, from: u8, mut targets: u64, them_occ: u64) {
    while targets != 0 {
        let to = pop_lsb(&mut targets);
        let flag = if (1u64 << to) & them_occ != 0 {
            MoveFlag::Capture
        } else {
            MoveFlag::Quiet
        };
        moves.push_move(Move::new(from, to, flag));
    }
}

const PROMOS: [MoveFlag; 4] = [
    MoveFlag::PromoQ,
    MoveFlag::PromoR,
    MoveFlag::PromoB,
    MoveFlag::PromoN,
];
const PROMO_CAPS: [MoveFlag; 4] = [
    MoveFlag::PromoQCap,
    MoveFlag::PromoRCap,
    MoveFlag::PromoBCap,
    MoveFlag::PromoNCap,
];

fn gen_pawns<S: MoveSink>(pos: &Position, moves: &mut S) {
    let us = pos.stm;
    let them = us.flip();
    let them_occ = pos.occ[them.index()];
    let empty = !pos.all;
    let white = us == Color::White;
    let promo_rank = if white { 7 } else { 0 };
    let start_rank = if white { 1 } else { 6 };

    let mut pawns = pos.pieces[us.index()][Piece::Pawn.index()];
    while pawns != 0 {
        let from = pop_lsb(&mut pawns);
        let one = if white { from + 8 } else { from - 8 };
        // Single push (to empty).
        if empty & (1u64 << one) != 0 {
            if rank_of(one) == promo_rank {
                for f in PROMOS {
                    moves.push_move(Move::new(from, one, f));
                }
            } else {
                moves.push_move(Move::new(from, one, MoveFlag::Quiet));
                // Double push.
                if rank_of(from) == start_rank {
                    let two = if white { from + 16 } else { from - 16 };
                    if empty & (1u64 << two) != 0 {
                        moves.push_move(Move::new(from, two, MoveFlag::DoublePush));
                    }
                }
            }
        }
        // Captures.
        let mut caps = pawn_attacks(us, from) & them_occ;
        while caps != 0 {
            let to = pop_lsb(&mut caps);
            if rank_of(to) == promo_rank {
                for f in PROMO_CAPS {
                    moves.push_move(Move::new(from, to, f));
                }
            } else {
                moves.push_move(Move::new(from, to, MoveFlag::Capture));
            }
        }
        // En passant.
        if let Some(ep) = pos.ep {
            if pawn_attacks(us, from) & (1u64 << ep) != 0 {
                moves.push_move(Move::new(from, ep, MoveFlag::EnPassant));
            }
        }
    }
}

fn gen_leapers_and_sliders<S: MoveSink>(pos: &Position, moves: &mut S) {
    let us = pos.stm;
    let them_occ = pos.occ[them_index(us)];
    let not_us = !pos.occ[us.index()];
    let occ = pos.all;

    let mut kn = pos.pieces[us.index()][Piece::Knight.index()];
    while kn != 0 {
        let from = pop_lsb(&mut kn);
        add_quiet_or_cap(moves, from, knight_attacks(from) & not_us, them_occ);
    }
    let mut bi = pos.pieces[us.index()][Piece::Bishop.index()];
    while bi != 0 {
        let from = pop_lsb(&mut bi);
        add_quiet_or_cap(moves, from, bishop_attacks(from, occ) & not_us, them_occ);
    }
    let mut ro = pos.pieces[us.index()][Piece::Rook.index()];
    while ro != 0 {
        let from = pop_lsb(&mut ro);
        add_quiet_or_cap(moves, from, rook_attacks(from, occ) & not_us, them_occ);
    }
    let mut qu = pos.pieces[us.index()][Piece::Queen.index()];
    while qu != 0 {
        let from = pop_lsb(&mut qu);
        add_quiet_or_cap(moves, from, queen_attacks(from, occ) & not_us, them_occ);
    }
    let mut ki = pos.pieces[us.index()][Piece::King.index()];
    while ki != 0 {
        let from = pop_lsb(&mut ki);
        add_quiet_or_cap(moves, from, king_attacks(from) & not_us, them_occ);
    }
}

#[inline]
fn them_index(us: Color) -> usize {
    us.flip().index()
}

fn gen_castling<S: MoveSink>(pos: &Position, moves: &mut S) {
    let us = pos.stm;
    let them = us.flip();
    let occ = pos.all;
    // (kingside_right, queenside_right, e, f, g, b, c, d, g_to, c_to)
    let (kr, qr, e, f, g, b, c, d) = if us == Color::White {
        (castle::WK, castle::WQ, 4u8, 5u8, 6u8, 1u8, 2u8, 3u8)
    } else {
        (castle::BK, castle::BQ, 60u8, 61u8, 62u8, 57u8, 58u8, 59u8)
    };
    let attacked = |sq: u8| is_square_attacked(pos, sq, them, occ);
    let empty = |sq: u8| occ & (1u64 << sq) == 0;

    // Kingside: f,g empty; king path e,f,g safe.
    if pos.castling & kr != 0
        && empty(f)
        && empty(g)
        && !attacked(e)
        && !attacked(f)
        && !attacked(g)
    {
        moves.push_move(Move::new(e, g, MoveFlag::KingCastle));
    }
    // Queenside: b,c,d empty; king path e,d,c safe.
    if pos.castling & qr != 0
        && empty(b)
        && empty(c)
        && empty(d)
        && !attacked(e)
        && !attacked(d)
        && !attacked(c)
    {
        moves.push_move(Move::new(e, c, MoveFlag::QueenCastle));
    }
}

/// All pseudo-legal moves (may leave the king in check; not castling-through-check).
pub fn generate_pseudo(pos: &Position, moves: &mut Vec<Move>) {
    gen_pawns(pos, moves);
    gen_leapers_and_sliders(pos, moves);
    gen_castling(pos, moves);
}

fn generate_pseudo_list(pos: &Position) -> MoveList {
    let mut moves = MoveList::new();
    gen_pawns(pos, &mut moves);
    gen_leapers_and_sliders(pos, &mut moves);
    gen_castling(pos, &mut moves);
    moves
}

/// Pseudo-legal NOISY moves only: captures, promotions (incl. push promotions)
/// and en passant — the quiescence workload (Search Patch 6). Castling and
/// quiet moves are never noisy.
pub fn generate_pseudo_noisy(pos: &Position, moves: &mut Vec<Move>) {
    generate_pseudo_noisy_into(pos, moves);
}

fn generate_pseudo_noisy_into<S: MoveSink>(pos: &Position, moves: &mut S) {
    let us = pos.stm;
    let them = us.flip();
    let them_occ = pos.occ[them.index()];
    let empty = !pos.all;
    let white = us == Color::White;
    let promo_rank = if white { 7 } else { 0 };

    let mut pawns = pos.pieces[us.index()][Piece::Pawn.index()];
    while pawns != 0 {
        let from = pop_lsb(&mut pawns);
        let one = if white { from + 8 } else { from - 8 };
        // Push promotions are forcing — they belong in quiescence.
        if rank_of(one) == promo_rank && empty & (1u64 << one) != 0 {
            for f in PROMOS {
                moves.push_move(Move::new(from, one, f));
            }
        }
        let mut caps = pawn_attacks(us, from) & them_occ;
        while caps != 0 {
            let to = pop_lsb(&mut caps);
            if rank_of(to) == promo_rank {
                for f in PROMO_CAPS {
                    moves.push_move(Move::new(from, to, f));
                }
            } else {
                moves.push_move(Move::new(from, to, MoveFlag::Capture));
            }
        }
        if let Some(ep) = pos.ep {
            if pawn_attacks(us, from) & (1u64 << ep) != 0 {
                moves.push_move(Move::new(from, ep, MoveFlag::EnPassant));
            }
        }
    }

    let occ = pos.all;
    let mut kn = pos.pieces[us.index()][Piece::Knight.index()];
    while kn != 0 {
        let from = pop_lsb(&mut kn);
        add_quiet_or_cap(moves, from, knight_attacks(from) & them_occ, them_occ);
    }
    let mut bi = pos.pieces[us.index()][Piece::Bishop.index()];
    while bi != 0 {
        let from = pop_lsb(&mut bi);
        add_quiet_or_cap(moves, from, bishop_attacks(from, occ) & them_occ, them_occ);
    }
    let mut ro = pos.pieces[us.index()][Piece::Rook.index()];
    while ro != 0 {
        let from = pop_lsb(&mut ro);
        add_quiet_or_cap(moves, from, rook_attacks(from, occ) & them_occ, them_occ);
    }
    let mut qu = pos.pieces[us.index()][Piece::Queen.index()];
    while qu != 0 {
        let from = pop_lsb(&mut qu);
        add_quiet_or_cap(moves, from, queen_attacks(from, occ) & them_occ, them_occ);
    }
    let mut ki = pos.pieces[us.index()][Piece::King.index()];
    while ki != 0 {
        let from = pop_lsb(&mut ki);
        add_quiet_or_cap(moves, from, king_attacks(from) & them_occ, them_occ);
    }
}

fn generate_pseudo_noisy_list(pos: &Position) -> MoveList {
    let mut moves = MoveList::new();
    generate_pseudo_noisy_into(pos, &mut moves);
    moves
}

/// Strictly legal noisy moves for the side to move.
pub fn generate_legal_noisy(pos: &mut Position) -> Vec<Move> {
    generate_legal_noisy_list(pos).into_vec()
}

/// Strictly legal noisy moves for the side to move, in a stack-backed list.
pub fn generate_legal_noisy_list(pos: &mut Position) -> MoveList {
    keep_legal(pos, generate_pseudo_noisy_list(pos))
}

/// Does the side to move have ANY legal move? Early-exits on the first one —
/// the cheap stalemate probe for noisy-only quiescence nodes.
pub fn has_legal_move(pos: &mut Position) -> bool {
    let pseudo = generate_pseudo_list(pos);
    let us = pos.stm;
    let them = us.flip();
    for i in 0..pseudo.len() {
        let mv = pseudo.get(i);
        pos.make(mv);
        let ksq = pos.king_sq(us);
        let ok = !is_square_attacked(pos, ksq, them, pos.all);
        pos.unmake();
        if ok {
            return true;
        }
    }
    false
}

/// All strictly legal moves for the side to move.
pub fn generate_legal(pos: &mut Position) -> Vec<Move> {
    generate_legal_list(pos).into_vec()
}

/// All strictly legal moves for the side to move, in a stack-backed list.
pub fn generate_legal_list(pos: &mut Position) -> MoveList {
    keep_legal(pos, generate_pseudo_list(pos))
}

/// Out of check, only king moves, moves of pinned pieces and en passant can be illegal, so
/// only those are played out and tested.
fn keep_legal(pos: &mut Position, mut moves: MoveList) -> MoveList {
    let us = pos.stm;
    let them = us.flip();
    let king_sq = pos.king_sq(us);
    let in_check = is_square_attacked(pos, king_sq, them, pos.all);
    let pinned = if in_check { 0 } else { pinned_pieces(pos, king_sq, us, them) };
    moves.retain(|&mv| {
        if !in_check
            && mv.from != king_sq
            && (pinned & (1u64 << mv.from)) == 0
            && mv.flag != MoveFlag::EnPassant
        {
            return true;
        }
        pos.make(mv);
        let ok = !is_square_attacked(pos, pos.king_sq(us), them, pos.all);
        pos.unmake();
        ok
    });
    moves
}

/// Bitboard of OUR pieces that are pinned to their king by an enemy slider.
/// A piece is pinned when exactly one of our pieces lies between our king and an
/// enemy slider that would attack the king if that piece moved. Uses the
/// `between_mask` intersection trick: two attack lookups per potential pinner.
fn pinned_pieces(pos: &Position, king_sq: u8, us: Color, them: Color) -> u64 {
    let ki = king_sq;
    let ui = us.index();
    let ti = them.index();

    // Potential pinners: enemy sliders on the king's lines. These are found with
    // X-RAY attacks (empty-board attacks from the king square), which see THROUGH
    // all pieces. The between_mask + count check below then identifies which of our
    // pieces (if any) are the sole blockers on each line.
    // (The earlier occ_no_king approach was wrong: removing the king from the
    // occupancy doesn't change attacks FROM the king square, so pieces between
    // the king and a slider blocked the pinner detection itself — perft caught it.)
    let diag_sliders = pos.pieces[ti][Piece::Bishop.index()] | pos.pieces[ti][Piece::Queen.index()];
    let orth_sliders = pos.pieces[ti][Piece::Rook.index()] | pos.pieces[ti][Piece::Queen.index()];

    let xray_diag = bishop_attacks(ki, 0);
    let xray_orth = rook_attacks(ki, 0);

    let diag_pinners = xray_diag & diag_sliders;
    let orth_pinners = xray_orth & orth_sliders;

    let mut pinned = 0u64;
    for pinners in [diag_pinners, orth_pinners] {
        let mut bb = pinners;
        while bb != 0 {
            let sq = bb.trailing_zeros() as u8;
            bb &= bb - 1;
            let between = crate::attacks::between_mask(sq, ki) & pos.all;
            if between.count_ones() == 1 && between & pos.occ[ui] != 0 {
                pinned |= between;
            }
        }
    }
    pinned
}

/// Is the side to move currently in check?
pub fn in_check(pos: &Position) -> bool {
    let us = pos.stm;
    is_square_attacked(pos, pos.king_sq(us), us.flip(), pos.all)
}

/// Does playing `mv` give check to the opponent? (make → test → unmake.)
pub fn gives_check(pos: &mut Position, mv: Move) -> bool {
    pos.make(mv);
    let opp = pos.stm; // after make, the opponent is to move
    let checked = is_square_attacked(pos, pos.king_sq(opp), opp.flip(), pos.all);
    pos.unmake();
    checked
}

/// King-safety facts about a node that decide which pseudo-legal moves are legal and which
/// give check, worked out once per node.
#[derive(Clone, Copy)]
pub struct NodeInfo {
    pub checkers: u64,
    pinned: u64,
    ksq: u8,
    /// Where a non-king move must land: anywhere, or on the checking line.
    pub target: u64,
}

impl NodeInfo {
    pub fn new(pos: &Position) -> NodeInfo {
        let us = pos.stm;
        let ksq = pos.king_sq(us);
        let checkers = crate::attacks::attackers_of(&pos.pieces, ksq, us.flip(), pos.all);
        let target = match checkers.count_ones() {
            0 => !0,
            1 => checkers | crate::attacks::between_mask(ksq, checkers.trailing_zeros() as u8),
            _ => 0,
        };
        NodeInfo { checkers, pinned: pinned_pieces(pos, ksq, us, us.flip()), ksq, target }
    }

    /// Legality of a pseudo-legal move.
    #[inline]
    pub fn legal(&self, pos: &Position, mv: Move) -> bool {
        let them = pos.stm.flip();
        let (from, to) = (1u64 << mv.from, 1u64 << mv.to);
        if mv.from == self.ksq {
            // Castling is generated only when its whole path is safe.
            return matches!(mv.flag, MoveFlag::KingCastle | MoveFlag::QueenCastle)
                || !is_square_attacked(pos, mv.to, them, pos.all ^ from);
        }
        if mv.flag == MoveFlag::EnPassant {
            let victim = 1u64 << (mv.to ^ 8);
            let occ = (pos.all ^ from ^ victim) | to;
            return crate::attacks::attackers_of(&pos.pieces, self.ksq, them, occ) & !victim == 0;
        }
        self.target & to != 0
            && (self.pinned & from == 0
                || crate::attacks::between_mask(self.ksq, mv.to) & from != 0
                || crate::attacks::between_mask(self.ksq, mv.from) & to != 0)
    }
}

fn shift_up(white: bool, bb: u64) -> u64 {
    if white {
        bb << 8
    } else {
        bb >> 8
    }
}

/// Pseudo-legal captures and promotions. `target` limits every move but the king's and en
/// passant.
pub fn generate_noisy_to(pos: &Position, target: u64, moves: &mut MoveList) {
    let us = pos.stm;
    let white = us == Color::White;
    let them_occ = pos.occ[them_index(us)];
    let mine = &pos.pieces[us.index()];
    let last_rank = if white { 0xFF00_0000_0000_0000 } else { 0xFF };
    let mut pawns = mine[Piece::Pawn.index()];
    while pawns != 0 {
        let from = pop_lsb(&mut pawns);
        let hits = pawn_attacks(us, from);
        let mut caps = hits & them_occ & target;
        while caps != 0 {
            let to = pop_lsb(&mut caps);
            if last_rank & (1 << to) != 0 {
                for f in PROMO_CAPS {
                    moves.push(Move::new(from, to, f));
                }
            } else {
                moves.push(Move::new(from, to, MoveFlag::Capture));
            }
        }
        if let Some(ep) = pos.ep {
            if hits & (1 << ep) != 0 {
                moves.push(Move::new(from, ep, MoveFlag::EnPassant));
            }
        }
        let mut push = shift_up(white, 1 << from) & last_rank & !pos.all & target;
        if push != 0 {
            let to = pop_lsb(&mut push);
            for f in PROMOS {
                moves.push(Move::new(from, to, f));
            }
        }
    }
    each_piece_move(pos, them_occ & target, them_occ, |from, to| {
        moves.push(Move::new(from, to, MoveFlag::Capture));
    });
}

/// Pseudo-legal moves that neither capture nor promote.
pub fn generate_quiet_to(pos: &Position, target: u64, in_check: bool, moves: &mut MoveList) {
    let us = pos.stm;
    let white = us == Color::White;
    let empty = !pos.all;
    let (last_rank, third) = if white {
        (0xFF00_0000_0000_0000u64, 0xFF_0000u64)
    } else {
        (0xFF, 0xFF00_0000_0000)
    };
    let one = shift_up(white, pos.pieces[us.index()][Piece::Pawn.index()]) & empty & !last_rank;
    let mut two = shift_up(white, one & third) & empty & target;
    let mut one = one & target;
    while one != 0 {
        let to = pop_lsb(&mut one);
        moves.push(Move::new(if white { to - 8 } else { to + 8 }, to, MoveFlag::Quiet));
    }
    while two != 0 {
        let to = pop_lsb(&mut two);
        moves.push(Move::new(if white { to - 16 } else { to + 16 }, to, MoveFlag::DoublePush));
    }
    each_piece_move(pos, empty & target, empty, |from, to| {
        moves.push(Move::new(from, to, MoveFlag::Quiet));
    });
    if !in_check {
        gen_castling(pos, moves);
    }
}

#[inline(always)]
fn each_piece_move(pos: &Position, to: u64, king_to: u64, mut f: impl FnMut(u8, u8)) {
    let mine = &pos.pieces[pos.stm.index()];
    for p in [Piece::Knight, Piece::Bishop, Piece::Rook, Piece::Queen, Piece::King] {
        let mut from_bb = mine[p.index()];
        while from_bb != 0 {
            let from = pop_lsb(&mut from_bb);
            let mut hits = match p {
                Piece::Knight => knight_attacks(from) & to,
                Piece::Bishop => bishop_attacks(from, pos.all) & to,
                Piece::Rook => rook_attacks(from, pos.all) & to,
                Piece::Queen => queen_attacks(from, pos.all) & to,
                _ => king_attacks(from) & king_to,
            };
            while hits != 0 {
                f(from, pop_lsb(&mut hits));
            }
        }
    }
}

/// Could `mv`, taken from a table, have been generated in this position?
pub fn is_pseudo_legal(pos: &Position, mv: Move) -> bool {
    let us = pos.stm;
    let Some((color, piece)) = pos.piece_at(mv.from) else { return false };
    if color != us {
        return false;
    }
    let to = 1u64 << mv.to;
    if matches!(mv.flag, MoveFlag::KingCastle | MoveFlag::QueenCastle) {
        let mut castles = MoveList::new();
        gen_castling(pos, &mut castles);
        return castles.as_slice().contains(&mv);
    }
    let takes = pos.occ[them_index(us)] & to != 0;
    let last_rank = rank_of(mv.to) == if us == Color::White { 7 } else { 0 };
    if piece == Piece::Pawn {
        let white = us == Color::White;
        let step = shift_up(white, 1 << mv.from);
        return last_rank == mv.flag.promo_piece().is_some()
            && match mv.flag {
                MoveFlag::EnPassant => {
                    pos.ep == Some(mv.to) && pawn_attacks(us, mv.from) & to != 0
                }
                MoveFlag::DoublePush => {
                    rank_of(mv.from) == if white { 1 } else { 6 }
                        && (step | to) & pos.all == 0
                        && shift_up(white, step) == to
                }
                f if f.is_capture() => takes && pawn_attacks(us, mv.from) & to != 0,
                _ => step == to && pos.all & to == 0,
            };
    }
    let hits = match piece {
        Piece::Knight => knight_attacks(mv.from),
        Piece::Bishop => bishop_attacks(mv.from, pos.all),
        Piece::Rook => rook_attacks(mv.from, pos.all),
        Piece::Queen => queen_attacks(mv.from, pos.all),
        _ => king_attacks(mv.from),
    };
    hits & to != 0
        && match mv.flag {
            MoveFlag::Quiet => pos.all & to == 0,
            MoveFlag::Capture => takes,
            _ => false,
        }
}

#[cfg(test)]
mod node_info_tests {
    use super::*;

    /// Walk a tree and compare the staged generators and tests with the reference generator.
    fn walk(pos: &mut Position, depth: u32, seen: &mut Vec<Move>) {
        let info = NodeInfo::new(pos);
        let key = |m: &Move| (m.from, m.to, m.flag as u8);
        let mut want = generate_legal(pos);
        want.sort_by_key(key);
        let mut list = MoveList::new();
        generate_noisy_to(pos, info.target, &mut list);
        generate_quiet_to(pos, info.target, info.checkers != 0, &mut list);
        let mut got: Vec<Move> =
            list.as_slice().iter().copied().filter(|&m| info.legal(pos, m)).collect();
        got.sort_by_key(key);
        assert_eq!(got, want, "{}", pos.to_fen());
        for &m in seen.iter() {
            let ok = is_pseudo_legal(pos, m) && info.legal(pos, m);
            assert_eq!(ok, want.contains(&m), "{m:?} in {}", pos.to_fen());
        }
        for &m in &want {
            for t in [-600, -100, 0, 1, 101, 330] {
                assert_eq!(
                    crate::see::see_ge(pos, m, t),
                    crate::see::see(pos, m.from, m.to) >= t,
                    "see {m:?} >= {t} in {}", pos.to_fen()
                );
            }
            if seen.len() < 400 && !seen.contains(&m) {
                seen.push(m);
            }
        }
        if depth > 0 {
            for m in want {
                pos.make(m);
                walk(pos, depth - 1, seen);
                pos.unmake();
            }
        }
    }

    #[test]
    fn staged_generation_matches_the_reference() {
        for fen in [
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
            "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1",
            "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1",
            "rnbq1k1r/pp1Pbppp/2p5/8/2B5/8/PPP1NnPP/RNBQK2R w KQ - 1 8",
        ] {
            walk(&mut Position::from_fen(fen).unwrap(), 2, &mut Vec::new());
        }
    }
}
