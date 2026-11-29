use shop::money::{total_cents, Item};

#[test]
fn big_totals_do_not_overflow() {
    let items = [Item { cents: 4_000_000_000, qty: 3 }];
    assert_eq!(total_cents(&items), 12_000_000_000u64);
}

#[test]
fn callers_compile_with_u64() {
    let c = shop::cart::Cart { items: vec![Item { cents: 10, qty: 3 }] };
    let t: u64 = c.total().into();
    assert_eq!(t, 30);
    assert!(shop::invoice::line(&c.items).contains("30"));
}
