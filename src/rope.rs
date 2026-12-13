//! A small two-level rope for the document text, indexed by unicode scalar values.
//!
//! The text is split into UTF-8 chunks of at most `MAX_CHUNK` bytes, grouped into
//! blocks of at most `MAX_BLOCK` chunks; both levels cache char counts. A
//! cursor cache makes edits with locality (typing) find their block in O(1),
//! and random positions cost O(blocks + chunks per block). ASCII chunks get
//! O(1) char->byte offsets; others scan at most `MAX_CHUNK` bytes.

const MAX_CHUNK: usize = 512;
const MAX_BLOCK: usize = 64;

#[derive(Clone, Debug, Default)]
struct Chunk {
    s: String,
    chars: usize,
}

/// Byte offset of the `ch`-th char of `s` (or `s.len()`).
#[inline]
fn byte_of(s: &str, chars: usize, ch: usize) -> usize {
    if s.len() == chars {
        return ch;
    }
    let mut seen = 0;
    for (i, &b) in s.as_bytes().iter().enumerate() {
        if b & 0xC0 != 0x80 {
            if seen == ch {
                return i;
            }
            seen += 1;
        }
    }
    s.len()
}

fn new_chunk(s: &str) -> Chunk {
    Chunk { s: s.to_string(), chars: s.chars().count() }
}

#[derive(Clone, Debug, Default)]
struct Block {
    chars: usize,
    chunks: Vec<Chunk>,
}

#[derive(Clone, Debug)]
pub struct Rope {
    blocks: Vec<Block>,
    len: usize,
    /// (block index, char position at which that block starts)
    cache: (usize, usize),
}

impl Default for Rope {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for Rope {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.to_string() == other.to_string()
    }
}

impl std::fmt::Display for Rope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for b in &self.blocks {
            for c in &b.chunks {
                f.write_str(&c.s)?;
            }
        }
        Ok(())
    }
}

impl From<&str> for Rope {
    fn from(s: &str) -> Self {
        let mut r = Rope::new();
        r.insert(0, s);
        r
    }
}

impl Rope {
    pub fn new() -> Self {
        Rope { blocks: vec![Block { chars: 0, chunks: vec![Chunk::default()] }], len: 0, cache: (0, 0) }
    }

    pub fn len_chars(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Block containing char `pos`; at a boundary prefers the earlier block.
    fn locate_block(&mut self, pos: usize) -> (usize, usize) {
        let (mut i, mut start) = self.cache;
        if i >= self.blocks.len() {
            (i, start) = (0, 0);
        }
        while i > 0 && pos <= start {
            i -= 1;
            start -= self.blocks[i].chars;
        }
        while pos > start + self.blocks[i].chars && i + 1 < self.blocks.len() {
            start += self.blocks[i].chars;
            i += 1;
        }
        self.cache = (i, start);
        (i, start)
    }

    /// (chunk index, chunk start) inside block `b` for char offset `off`;
    /// at a boundary prefers the earlier chunk.
    fn locate_chunk(b: &Block, off: usize) -> (usize, usize) {
        let mut start = 0;
        for (j, c) in b.chunks.iter().enumerate() {
            if off <= start + c.chars {
                return (j, start);
            }
            start += c.chars;
        }
        (b.chunks.len() - 1, start - b.chunks.last().unwrap().chars)
    }

    pub fn insert(&mut self, pos: usize, text: &str) {
        assert!(pos <= self.len, "insert out of bounds");
        if text.is_empty() {
            return;
        }
        let n = text.chars().count();
        let (bi, bstart) = self.locate_block(pos);
        let b = &mut self.blocks[bi];
        let (ci, cstart) = Self::locate_chunk(b, pos - bstart);
        let c = &mut b.chunks[ci];
        let at = byte_of(&c.s, c.chars, pos - bstart - cstart);
        c.s.insert_str(at, text);
        c.chars += n;
        b.chars += n;
        self.len += n;
        if c.s.len() > MAX_CHUNK {
            let big = std::mem::take(c);
            let mut pieces = Vec::new();
            let mut rest: &str = &big.s;
            while !rest.is_empty() {
                let mut cut = rest.len().min(MAX_CHUNK / 2);
                while !rest.is_char_boundary(cut) {
                    cut += 1;
                }
                let (x, y) = rest.split_at(cut);
                pieces.push(new_chunk(x));
                rest = y;
            }
            b.chunks.splice(ci..ci + 1, pieces);
            if b.chunks.len() > MAX_BLOCK {
                self.split_block(bi);
            }
        }
    }

    fn split_block(&mut self, bi: usize) {
        let mut tail: Vec<Block> = Vec::new();
        let b = &mut self.blocks[bi];
        while b.chunks.len() > MAX_BLOCK {
            let at = b.chunks.len() - MAX_BLOCK / 2;
            let chunks: Vec<Chunk> = b.chunks.drain(at..).collect();
            let chars = chunks.iter().map(|c| c.chars).sum();
            b.chars -= chars;
            tail.push(Block { chars, chunks });
        }
        tail.reverse();
        self.blocks.splice(bi + 1..bi + 1, tail);
        self.cache = (0, 0);
    }

    pub fn remove(&mut self, pos: usize, mut len: usize) {
        assert!(pos + len <= self.len, "remove out of bounds");
        while len > 0 {
            let (mut bi, mut bstart) = self.locate_block(pos);
            if pos == bstart + self.blocks[bi].chars {
                bstart += self.blocks[bi].chars;
                bi += 1;
            }
            let b = &mut self.blocks[bi];
            let off = pos - bstart;
            let (mut ci, mut cstart) = Self::locate_chunk(b, off);
            if off == cstart + b.chunks[ci].chars {
                cstart += b.chunks[ci].chars;
                ci += 1;
            }
            let c = &mut b.chunks[ci];
            let coff = off - cstart;
            let take = len.min(c.chars - coff);
            let b0 = byte_of(&c.s, c.chars, coff);
            let b1 = b0 + byte_of(&c.s[b0..], c.chars - coff, take);
            c.s.replace_range(b0..b1, "");
            c.chars -= take;
            b.chars -= take;
            self.len -= take;
            len -= take;
            if c.chars == 0 && b.chunks.len() > 1 {
                b.chunks.remove(ci);
            }
            if b.chars == 0 && self.blocks.len() > 1 {
                self.blocks.remove(bi);
                self.cache = (0, 0);
            } else {
                self.cache = (bi, bstart);
            }
        }
    }

    pub fn heap_size(&self) -> usize {
        self.blocks.capacity() * std::mem::size_of::<Block>()
            + self
                .blocks
                .iter()
                .map(|b| {
                    b.chunks.capacity() * std::mem::size_of::<Chunk>()
                        + b.chunks.iter().map(|c| c.s.capacity()).sum::<usize>()
                })
                .sum::<usize>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn rope_matches_vec_char(ops in prop::collection::vec((any::<bool>(), 0usize..10_000, "[a-cé😀\\n]{0,300}", 0usize..400), 1..200)) {
            let mut r = Rope::new();
            let mut v: Vec<char> = Vec::new();
            for (ins, p, s, l) in ops {
                if ins || v.is_empty() {
                    let p = p % (v.len() + 1);
                    r.insert(p, &s);
                    let cs: Vec<char> = s.chars().collect();
                    v.splice(p..p, cs);
                } else {
                    let p = p % v.len();
                    let l = l.min(v.len() - p);
                    r.remove(p, l);
                    v.drain(p..p + l);
                }
                prop_assert_eq!(r.len_chars(), v.len());
            }
            prop_assert_eq!(r.to_string(), v.iter().collect::<String>());
        }
    }

    /// Long random edit sequence that grows the document well past one block
    /// (exercises chunk and block splits and removals), checked against Vec<char>.
    #[test]
    fn rope_large_random() {
        let mut rng = crate::rng::Rng::new(42);
        let alphabet: Vec<char> = "abcdefé😀\n ".chars().collect();
        let mut r = Rope::new();
        let mut v: Vec<char> = Vec::new();
        for i in 0..30_000 {
            let grow = i < 20_000;
            if v.is_empty() || rng.chance(if grow { 0.7 } else { 0.35 }) {
                let p = if rng.chance(0.5) { v.len() } else { rng.below(v.len() + 1) };
                let n = if rng.chance(0.02) { 2000 } else { 1 + rng.below(20) };
                let s: String = (0..n).map(|_| alphabet[rng.below(alphabet.len())]).collect();
                r.insert(p, &s);
                v.splice(p..p, s.chars());
            } else {
                let p = rng.below(v.len());
                let max = if rng.chance(0.02) { 5000 } else { 30 };
                let l = (1 + rng.below(max)).min(v.len() - p);
                r.remove(p, l);
                v.drain(p..p + l);
            }
            assert_eq!(r.len_chars(), v.len());
            if i % 2000 == 0 {
                assert_eq!(r.to_string(), v.iter().collect::<String>());
            }
        }
        assert!(r.blocks.len() > 1 || v.len() < 10_000);
        assert_eq!(r.to_string(), v.iter().collect::<String>());
    }
}
