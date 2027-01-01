// A stand-in for src/score.rs that records which terms were used.
pub struct Score { pub terms: Vec<(u16,i8)> }
thread_local!{ pub static LAST: std::cell::RefCell<(Vec<(u16,i8)>,i32)> = Default::default(); }
impl Score { pub fn new()->Score{Score{terms:Vec::with_capacity(80)}}
 pub fn add(&mut self, side:usize, t:usize, n:i32){ if n!=0 { self.terms.push((t as u16, if side==0 {n as i8} else {-n as i8})) } }
 pub fn blend(&self, phase:i32)->i32 { LAST.with(|l| *l.borrow_mut()=(self.terms.clone(),phase)); 0 } }
