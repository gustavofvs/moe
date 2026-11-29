use crate::money::{calc_total, Item};

pub struct Cart {
    pub items: Vec<Item>,
}

impl Cart {
    pub fn total(&self) -> u32 {
        calc_total(&self.items)
    }
}
