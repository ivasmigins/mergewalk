//! A deliberately simple `Seq`: one Vec entry per character, linear scans
//! everywhere. Used to get Eg-walker correct before optimising, and as a second
//! oracle for the B-tree implementation.

use crate::causalgraph::LV;
use crate::walker::{DelPiece, NONE, PH_BASE, Seq};

#[derive(Clone, Copy, Debug)]
struct NItem {
    id: LV,
    ol: LV,
    or: LV,
    state: u32,
    del: bool,
}

#[derive(Clone, Debug, Default)]
pub struct NaiveSeq {
    items: Vec<NItem>,
}

impl NaiveSeq {
    /// Debug view: (id, prepare state, effect-deleted) for every item, in order.
    pub fn items(&self) -> Vec<(LV, u32, bool)> {
        self.items.iter().map(|it| (it.id, it.state, it.del)).collect()
    }

    fn idx_of(&self, id: LV) -> usize {
        self.items.iter().position(|it| it.id == id).expect("unknown item id")
    }

    fn effect_before(&self, idx: usize) -> usize {
        self.items[..idx].iter().filter(|it| !it.del).count()
    }

    fn insert_one(&mut self, id: LV, pos: usize, before: &dyn Fn(LV, LV) -> bool) -> usize {
        let n = self.items.len();
        let (left_idx, start) = if pos == 0 {
            (None, 0)
        } else {
            let mut c = 0;
            let mut found = None;
            for (i, it) in self.items.iter().enumerate() {
                if it.state == 1 {
                    c += 1;
                    if c == pos {
                        found = Some(i);
                        break;
                    }
                }
            }
            let i = found.expect("insert position out of range");
            (Some(i), i + 1)
        };
        let right_idx = (start..n).find(|&i| self.items[i].state != 0);
        let left = left_idx.map_or(-1, |i| i as isize);
        let right = right_idx.map_or(n as isize, |i| i as isize);
        let pos_of = |id: LV, none: isize| if id == NONE { none } else { self.idx_of(id) as isize };

        let mut scanning = false;
        let mut dest = start;
        let mut i = start;
        loop {
            if !scanning {
                dest = i;
            }
            if i as isize == right || i == n {
                break;
            }
            let other = self.items[i];
            let oleft = pos_of(other.ol, -1);
            if oleft < left {
                break;
            }
            if oleft == left {
                let oright = pos_of(other.or, n as isize);
                if oright == right {
                    if before(id, other.id) {
                        break;
                    }
                    scanning = false;
                } else if oright < right {
                    scanning = true;
                } else {
                    scanning = false;
                }
            }
            i += 1;
        }
        let item = NItem {
            id,
            ol: left_idx.map_or(NONE, |i| self.items[i].id),
            or: right_idx.map_or(NONE, |i| self.items[i].id),
            state: 1,
            del: false,
        };
        self.items.insert(dest, item);
        self.effect_before(dest)
    }
}

impl Seq for NaiveSeq {
    fn with_placeholder(len: usize) -> Self {
        NaiveSeq { items: (0..len).map(|i| NItem { id: PH_BASE + i, ol: NONE, or: NONE, state: 1, del: false }).collect() }
    }

    fn insert(&mut self, id: LV, len: usize, pos: usize, before: &dyn Fn(LV, LV) -> bool) -> usize {
        let mut first = 0;
        for k in 0..len {
            let e = self.insert_one(id + k, pos + k, before);
            if k == 0 {
                first = e;
            }
        }
        first
    }

    fn delete(&mut self, pos: usize, len: usize, out: &mut Vec<DelPiece>) {
        for _ in 0..len {
            let mut c = 0;
            let i = self
                .items
                .iter()
                .position(|it| {
                    if it.state == 1 {
                        if c == pos {
                            return true;
                        }
                        c += 1;
                    }
                    false
                })
                .expect("delete position out of range");
            let effect = if self.items[i].del { None } else { Some(self.effect_before(i)) };
            self.items[i].state += 1;
            self.items[i].del = true;
            out.push(DelPiece { target: self.items[i].id, len: 1, effect });
        }
    }

    fn adjust(&mut self, id: LV, len: usize, delta: i32) {
        for k in 0..len {
            let i = self.idx_of(id + k);
            let s = self.items[i].state as i32 + delta;
            debug_assert!(s >= 0);
            self.items[i].state = s as u32;
        }
    }

    fn heap_size(&self) -> usize {
        self.items.capacity() * std::mem::size_of::<NItem>()
    }
}
