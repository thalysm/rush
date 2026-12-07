//! `TimeRanges`.

use rush_media::{TimeRanges, RANGE_TOLERANCE};

#[test]
fn add_merges() {
    let mut r = TimeRanges::new();
    assert!(r.is_empty());
    assert_eq!(r.end(), None);
    r.add(5.0, 6.0);
    r.add(0.0, 1.0);
    r.add(2.0, 3.0);
    assert_eq!(r.ranges(), &[(0.0, 1.0), (2.0, 3.0), (5.0, 6.0)]);
    // Encostado dentro da folga une.
    r.add(1.0 + RANGE_TOLERANCE / 2.0, 2.0);
    assert_eq!(r.ranges(), &[(0.0, 3.0), (5.0, 6.0)]);
    // Fora da folga não une.
    r.add(3.01, 4.0);
    assert_eq!(r.len(), 3);
    // Uma faixa que cobre várias.
    r.add(2.5, 5.5);
    assert_eq!(r.ranges(), &[(0.0, 6.0)]);
    // Vazias e invertidas são ignoradas.
    r.add(8.0, 8.0);
    r.add(9.0, 8.0);
    r.add(f64::NAN, 1.0);
    assert_eq!(r.len(), 1);
    assert_eq!((r.start(), r.end()), (Some(0.0), Some(6.0)));
    let mut z = TimeRanges::new();
    z.add_with_tolerance(0.0, 1.0, 0.0);
    z.add_with_tolerance(1.0005, 2.0, 0.0);
    assert_eq!(z.len(), 2);
}

#[test]
fn remove_splits() {
    let mut r = TimeRanges::new();
    r.add(0.0, 10.0);
    r.remove(3.0, 4.0);
    assert_eq!(r.ranges(), &[(0.0, 3.0), (4.0, 10.0)]);
    r.remove(-1.0, 1.0);
    r.remove(9.0, f64::INFINITY);
    assert_eq!(r.ranges(), &[(1.0, 3.0), (4.0, 9.0)]);
    r.remove(2.0, 5.0);
    assert_eq!(r.ranges(), &[(1.0, 2.0), (5.0, 9.0)]);
    r.remove(0.0, 100.0);
    assert!(r.is_empty());
}

#[test]
fn intersect_and_contains() {
    let mut v = TimeRanges::new();
    v.add(0.0, 4.0);
    v.add(6.0, 10.0);
    let mut a = TimeRanges::new();
    a.add(1.0, 7.0);
    a.add(9.0, 12.0);
    let i = v.intersect(&a);
    assert_eq!(i.ranges(), &[(1.0, 4.0), (6.0, 7.0), (9.0, 10.0)]);
    assert_eq!(v.intersect(&TimeRanges::new()), TimeRanges::new());
    assert!(i.contains(1.0) && i.contains(3.999) && !i.contains(4.0) && !i.contains(5.0));
    assert!(!i.contains(0.5) && i.contains(9.5) && !i.contains(10.0));
    assert_eq!(i.range_at(6.5), Some((6.0, 7.0)));
    assert_eq!(i.range_at(8.0), None);
    let mut u = TimeRanges::new();
    u.union(&v);
    u.union(&a);
    assert_eq!(u.ranges(), &[(0.0, 12.0)]);
}
