#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub cents: u32,
    pub qty: u32,
}

/// Total of the items, in cents.
pub fn calc_total(items: &[Item]) -> u32 {
    items.iter().map(|i| i.cents * i.qty).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums() {
        assert_eq!(calc_total(&[Item { cents: 150, qty: 2 }, Item { cents: 5, qty: 1 }]), 305);
    }
}
