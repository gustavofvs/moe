use crate::money::{calc_total, Item};

pub fn line(items: &[Item]) -> String {
    format!("TOTAL {} cents", calc_total(items))
}
