use crate::money::{self, Item};

pub fn grand_total(orders: &[Vec<Item>]) -> u64 {
    orders.iter().map(|o| u64::from(money::calc_total(o))).sum()
}
