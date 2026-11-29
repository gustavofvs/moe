//! The tile layout of a session, after Claude Desktop's side-pane store
//! (epitaxy.sidePaneStore.v1): a tree of tiles and stacks. The chat is a tile like any
//! other; opening a pane inserts its tile with the size that kind had last time
//! (`last_flex`), splitters move flex between neighbours, and every session keeps its own
//! layout.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pane {
    Chat,
    /// Nothing chosen yet: the list of panes (Claude's empty side pane).
    Picker,
    Changes,
    Browser,
    Terminal,
    Side,
    Tasks,
}

impl Pane {
    /// Panes the user can open, in Claude's menu order.
    pub const MENU: [Pane; 5] = [Pane::Changes, Pane::Browser, Pane::Terminal, Pane::Side, Pane::Tasks];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dir {
    Row,
    Column,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Node {
    Tile { pane: Pane, flex: f32 },
    Stack { id: u64, dir: Dir, flex: f32, children: Vec<Node> },
}

impl Node {
    pub fn flex(&self) -> f32 {
        match self {
            Node::Tile { flex, .. } | Node::Stack { flex, .. } => *flex,
        }
    }

    fn set_flex(&mut self, f: f32) {
        match self {
            Node::Tile { flex, .. } | Node::Stack { flex, .. } => *flex = f,
        }
    }
}

/// The smallest share a tile can be dragged down to.
pub const MIN_FLEX: f32 = 0.15;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub root: Node,
    next_id: u64,
}

impl Default for Layout {
    fn default() -> Self {
        Layout { root: Node::Stack { id: 1, dir: Dir::Row, flex: 1., children: vec![Node::Tile { pane: Pane::Chat, flex: 1. }] }, next_id: 2 }
    }
}

impl Layout {
    pub fn panes(&self) -> Vec<Pane> {
        fn walk(n: &Node, out: &mut Vec<Pane>) {
            match n {
                Node::Tile { pane, .. } => out.push(*pane),
                Node::Stack { children, .. } => children.iter().for_each(|c| walk(c, out)),
            }
        }
        let mut v = vec![];
        walk(&self.root, &mut v);
        v
    }

    pub fn has(&self, p: Pane) -> bool {
        self.panes().contains(&p)
    }

    /// Opens `p` (replacing the picker if it is showing) or closes it when open.
    /// Side panes go in one column to the right of the chat, like Claude's.
    pub fn toggle(&mut self, p: Pane, last_flex: f32) -> bool {
        if self.has(p) {
            self.remove(p);
            return false;
        }
        if self.has(Pane::Picker) {
            self.replace(Pane::Picker, p);
            return true;
        }
        let Node::Stack { children, .. } = &mut self.root else { return false };
        // The side column: the first stack after the chat, made on first use.
        let side = children.iter_mut().find(|c| matches!(c, Node::Stack { dir: Dir::Column, .. }));
        match side {
            Some(Node::Stack { children: col, .. }) => col.push(Node::Tile { pane: p, flex: 1. }),
            _ => {
                let id = self.next_id;
                self.next_id += 1;
                let Node::Stack { children, .. } = &mut self.root else { unreachable!() };
                children.push(Node::Stack { id, dir: Dir::Column, flex: last_flex.max(MIN_FLEX), children: vec![Node::Tile { pane: p, flex: 1. }] });
            }
        }
        true
    }

    /// Shows the side area with the pane list (no pane chosen yet).
    pub fn open_picker(&mut self, last_flex: f32) {
        if !self.panes().iter().any(|p| *p != Pane::Chat) {
            self.toggle(Pane::Picker, last_flex);
        }
    }

    /// True when anything besides the chat is open.
    pub fn side_open(&self) -> bool {
        self.panes().iter().any(|p| *p != Pane::Chat)
    }

    /// Closes every side pane.
    pub fn close_side(&mut self) {
        for p in self.panes() {
            if p != Pane::Chat {
                self.remove(p);
            }
        }
    }

    fn replace(&mut self, from: Pane, to: Pane) {
        fn walk(n: &mut Node, from: Pane, to: Pane) {
            match n {
                Node::Tile { pane, .. } if *pane == from => *pane = to,
                Node::Tile { .. } => {}
                Node::Stack { children, .. } => children.iter_mut().for_each(|c| walk(c, from, to)),
            }
        }
        walk(&mut self.root, from, to);
    }

    pub fn remove(&mut self, p: Pane) {
        fn walk(n: &mut Node, p: Pane) {
            if let Node::Stack { children, .. } = n {
                children.retain(|c| !matches!(c, Node::Tile { pane, .. } if *pane == p));
                children.iter_mut().for_each(|c| walk(c, p));
                // Empty stacks go; a stack left with one child keeps it.
                children.retain(|c| !matches!(c, Node::Stack { children, .. } if children.is_empty()));
            }
        }
        walk(&mut self.root, p);
    }

    /// The flex of the side column (what `last_flex` remembers).
    pub fn side_flex(&self) -> Option<f32> {
        let Node::Stack { children, .. } = &self.root else { return None };
        children.iter().find(|c| matches!(c, Node::Stack { dir: Dir::Column, .. })).map(Node::flex)
    }

    /// Moves the splitter after child `index` of stack `stack` so it sits at `frac`
    /// (0..1) of the stack's length. Neighbours share their flex; none goes below MIN_FLEX.
    pub fn drag(&mut self, stack: u64, index: usize, frac: f32) {
        fn find(n: &mut Node, id: u64) -> Option<&mut Vec<Node>> {
            let Node::Stack { id: sid, children, .. } = n else { return None };
            if *sid == id {
                return Some(children);
            }
            children.iter_mut().find_map(|c| find(c, id))
        }
        let Some(children) = find(&mut self.root, stack) else { return };
        if index + 1 >= children.len() {
            return;
        }
        let total: f32 = children.iter().map(Node::flex).sum();
        let before: f32 = children[..index].iter().map(Node::flex).sum();
        let pair = children[index].flex() + children[index + 1].flex();
        let min = MIN_FLEX * total;
        let a = (frac.clamp(0., 1.) * total - before).clamp(min, (pair - min).max(min));
        children[index].set_flex(a);
        children[index + 1].set_flex(pair - a);
    }

    /// Stack ids, for the renderer.
    pub fn alloc_ids(&mut self) {
        fn walk(n: &mut Node, next: &mut u64) {
            if let Node::Stack { id, children, .. } = n {
                if *id == 0 {
                    *id = *next;
                    *next += 1;
                }
                children.iter_mut().for_each(|c| walk(c, next));
            }
        }
        let mut next = self.next_id;
        walk(&mut self.root, &mut next);
        self.next_id = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panes_open_in_a_side_column_and_close_back_to_the_chat() {
        let mut l = Layout::default();
        assert!(!l.side_open());
        l.open_picker(0.6);
        assert_eq!(l.panes(), [Pane::Chat, Pane::Picker]);
        l.toggle(Pane::Terminal, 0.6);
        assert_eq!(l.panes(), [Pane::Chat, Pane::Terminal], "the picker becomes the pane");
        l.toggle(Pane::Browser, 0.6);
        assert_eq!(l.panes(), [Pane::Chat, Pane::Terminal, Pane::Browser]);
        assert_eq!(l.side_flex(), Some(0.6));
        l.toggle(Pane::Terminal, 0.6);
        l.toggle(Pane::Browser, 0.6);
        assert_eq!(l.panes(), [Pane::Chat]);
        assert!(!l.side_open());
    }

    #[test]
    fn dragging_moves_flex_between_neighbours_with_a_floor() {
        let mut l = Layout::default();
        l.toggle(Pane::Changes, 1.);
        l.drag(1, 0, 0.75);
        let Node::Stack { children, .. } = &l.root else { panic!() };
        let (a, b) = (children[0].flex(), children[1].flex());
        assert!((a / (a + b) - 0.75).abs() < 1e-4, "{a} {b}");
        l.drag(1, 0, 0.99);
        let Node::Stack { children, .. } = &l.root else { panic!() };
        assert!(children[1].flex() >= MIN_FLEX * 2. - 1e-4);
    }

    #[test]
    fn layouts_round_trip_as_json() {
        let mut l = Layout::default();
        l.toggle(Pane::Side, 0.5);
        let back: Layout = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        assert_eq!(back, l);
    }
}
