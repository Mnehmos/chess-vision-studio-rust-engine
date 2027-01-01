// Fits the evaluation's weights to scored self-play positions. Reads JSON lines on stdin.
#[path="../src/bits.rs"] mod bits; #[path="../src/board.rs"] mod board; #[path="../src/eval.rs"] mod eval; mod score;
use std::io::*;
fn num(l:&str,k:&str)->f32{ let i=l.find(k).unwrap()+k.len(); let s=&l[i..]; let e=s.find(|c|c==','||c=='}').unwrap(); s[..e].parse().unwrap() }
struct P{start:u32,len:u16,phase:f32,cp:f32,res:f32}
fn main(){
 let n=eval::TERMS; let mut ps:Vec<P>=vec![]; let mut fs:Vec<(u16,i8)>=vec![];
 let want:usize=std::env::args().nth(1).unwrap().parse().unwrap();
 for l in BufReader::with_capacity(1<<20,stdin()).lines(){ let l=l.unwrap(); if !l.contains("\"quiet\":true"){continue}
  let f=&l[8..8+l[8..].find('"').unwrap()]; let Some(mut b)=board::Board::from_fen(f) else{continue}; if b.in_check(){continue}
  b.quiet_plies=0; eval::evaluate(&b); let cp=num(&l,"\"cp\":"); if cp.abs()>2000.{continue}
  score::LAST.with(|x|{let x=x.borrow(); ps.push(P{start:fs.len() as u32,len:x.0.len() as u16,phase:x.1 as f32/24.,cp,res:num(&l,"\"res\":")}); fs.extend(&x.0);});
  if ps.len()>=want{break} }
 eprintln!("{} positions, {} features, mean res {}",ps.len(),fs.len(),ps.iter().map(|p|p.res as f64).sum::<f64>()/ps.len() as f64);
 let k=200f32; let sig=|x:f32|1./(1.+(-x/k).exp());
 let hold=ps.len()/20; let (test,train)=ps.split_at(hold);
 let mut w=vec![0f32;2*n]; for (p,v) in [90.,330.,350.,500.,1000.].iter().enumerate(){for s in 0..64{w[2*(p*64+s)]=*v;w[2*(p*64+s)+1]=*v;}}
 let (mut m,mut v)=(vec![0f32;2*n],vec![0f32;2*n]);
 let ev=|w:&[f32],p:&P|{let (mut a,mut b)=(0.,0.); for &(t,c) in &fs[p.start as usize..p.start as usize+p.len as usize]{a+=w[2*t as usize]*c as f32;b+=w[2*t as usize+1]*c as f32;} a*p.phase+b*(1.-p.phase)};
 let tgt=|p:&P|0.3*p.res+0.7*sig(p.cp);
 let loss=|w:&[f32]|test.iter().map(|p|((sig(ev(w,p))-tgt(p)) as f64).powi(2)).sum::<f64>()/test.len() as f64;
 let bs=16384; let mut t=0i32; let epochs=14; 
 for e in 0..epochs{ let lr= if e<7 {1.0} else {1.0*0.5f32.powi(e-6)};
  for bi in 0..train.len()/bs { // strided batches mix games
   t+=1; let nb=train.len()/bs; let gs:Vec<Vec<f32>>=std::thread::scope(|s|{let hs:Vec<_>=(0..3).map(|j|{let w=&w;let ev=&ev;let tgt=&tgt;let fs=&fs;s.spawn(move||{let mut g=vec![0f32;2*n];let mut i=bi+j*nb; while i<train.len(){let p=&train[i];let s=sig(ev(w,p));let d=(s-tgt(p))*s*(1.-s);for &(t,c) in &fs[p.start as usize..p.start as usize+p.len as usize]{g[2*t as usize]+=d*p.phase*c as f32;g[2*t as usize+1]+=d*(1.-p.phase)*c as f32;} i+=3*nb;} g})}).collect();hs.into_iter().map(|h|h.join().unwrap()).collect()});
   let (c1,c2)=(1.-0.9f32.powi(t),1.-0.999f32.powi(t));
   for i in 0..2*n{let g=gs.iter().map(|x|x[i]).sum::<f32>()/bs as f32; m[i]=0.9*m[i]+0.1*g; v[i]=0.999*v[i]+0.001*g*g; w[i]-=lr*(m[i]/c1)/((v[i]/c2).sqrt()+1e-7);}
  } eprintln!("epoch {e} held-out loss {:.6}",loss(&w)); }
 println!("//! Written by tune/main.rs from the engine project's own self-play positions. Don't edit.\n\nconst fn w(early: i32, late: i32) -> i32 {{\n    early + late * 65536\n}}\n\npub static WEIGHTS: [i32; {n}] = [");
 for r in 0..n{ print!("{}w({}, {}),{}", if r%8==0{"    "}else{" "}, w[2*r].round() as i32, w[2*r+1].round() as i32, if r%8==7||r==n-1{"\n"}else{""}); }
 println!("];");
}
