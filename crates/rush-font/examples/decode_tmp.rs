fn main() {
    let a: Vec<String> = std::env::args().collect();
    let d = std::fs::read(&a[1]).unwrap();
    std::fs::write(&a[2], rush_font::decode(&d).unwrap()).unwrap();
}
