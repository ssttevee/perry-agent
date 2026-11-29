//! Spike.
pub fn probe() -> usize {
    let mut t = libghostty_vt::Terminal::new(80, 24).unwrap();
    t.vt_write(b"hi");
    t.cols().unwrap() as usize
}
