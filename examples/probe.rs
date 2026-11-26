fn main() {
    use terminal_renderer::{feed, Screen};
    let mut s = Screen::new(20, 2);
    feed(&mut s, b"hello\rworld");
    println!("{:?}", s.text_lines());
    for c in 0..8 {
        println!("{}: {:?}", c, s.cell(0, c).unwrap().ch);
    }
}
