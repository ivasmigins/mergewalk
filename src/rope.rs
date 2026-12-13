//! A small chunked rope for the document text, indexed by unicode scalar values.
//!
//! The text is a list of UTF-8 chunks (each <= `MAX_CHUNK` bytes) with cached
//! char counts, plus a cursor cache so that edits with locality (typing) find
//! their chunk in O(1). ASCII-only chunks get O(1) char->byte offsets.

const MAX_CHUNK: usize = 2048;

#[derive(Clone, Debug, Default)]
struct Chunk {
    s: String,
    chars: usize,
}

impl Chunk {
    #[inline]
    fn byte_of(&self, ch: usize) -> usize {
        if self.s.len() == self.chars {
            ch
        } else {
            self.s.char_indices().nth(ch).map_or(self.s.len(), |(i, _)| i)
        }
    }
}

#[derive(Clone, Debug)]
pub struct Rope {
    chunks: Vec<Chunk>,
    len: usize,
    /// (chunk index, char position at which that chunk starts)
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
        for c in &self.chunks {
            f.write_str(&c.s)?;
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
        Rope { chunks: vec![Chunk::default()], len: 0, cache: (0, 0) }
    }


    pub fn len_chars(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Find chunk containing char `pos`. If `pos` is at a chunk boundary, prefers
    /// the earlier chunk (so appends extend the previous chunk).
    fn locate(&mut self, pos: usize) -> (usize, usize) {
        let (mut i, mut start) = self.cache;
        if i >= self.chunks.len() {
            i = 0;
            start = 0;
        }
        // Move backwards.
        while pos < start || (pos == start && i > 0 && start > 0) {
            if i == 0 {
                break;
            }
            i -= 1;
            start -= self.chunks[i].chars;
        }
        // Move forwards.
        while pos > start + self.chunks[i].chars && i + 1 < self.chunks.len() {
            start += self.chunks[i].chars;
            i += 1;
        }
        self.cache = (i, start);
        (i, start)
    }

    pub fn insert(&mut self, pos: usize, text: &str) {
        assert!(pos <= self.len, "insert out of bounds");
        if text.is_empty() {
            return;
        }
        let n = text.chars().count();
        let (i, start) = self.locate(pos);
        let c = &mut self.chunks[i];
        let b = c.byte_of(pos - start);
        c.s.insert_str(b, text);
        c.chars += n;
        self.len += n;
        if c.s.len() > MAX_CHUNK {
            self.split_chunk(i);
        }
    }

    fn split_chunk(&mut self, i: usize) {
        let big = std::mem::take(&mut self.chunks[i]);
        let mut pieces: Vec<Chunk> = Vec::new();
        let mut rest: &str = &big.s;
        while !rest.is_empty() {
            let mut cut = rest.len().min(MAX_CHUNK / 2);
            while !rest.is_char_boundary(cut) {
                cut += 1;
            }
            let (a, b) = rest.split_at(cut);
            pieces.push(Chunk { s: a.to_string(), chars: a.chars().count() });
            rest = b;
        }
        self.chunks.splice(i..i + 1, pieces);
        self.cache = (0, 0);
    }

    pub fn remove(&mut self, pos: usize, mut len: usize) {
        assert!(pos + len <= self.len, "remove out of bounds");
        self.len -= len;
        while len > 0 {
            let (mut i, mut start) = self.locate(pos);
            if pos == start + self.chunks[i].chars {
                // At the end of chunk i; the content lives in the next one.
                start += self.chunks[i].chars;
                i += 1;
            }
            let c = &mut self.chunks[i];
            let off = pos - start;
            let take = len.min(c.chars - off);
            let b0 = c.byte_of(off);
            let b1 = if c.s.len() == c.chars { b0 + take } else { b0 + c.s[b0..].char_indices().nth(take).map_or(c.s.len() - b0, |(j, _)| j) };
            c.s.replace_range(b0..b1, "");
            c.chars -= take;
            len -= take;
            if c.chars == 0 && self.chunks.len() > 1 {
                self.chunks.remove(i);
                self.cache = (0, 0);
            } else {
                self.cache = (i, start);
            }
        }
    }

    pub fn heap_size(&self) -> usize {
        self.chunks.capacity() * std::mem::size_of::<Chunk>() + self.chunks.iter().map(|c| c.s.capacity()).sum::<usize>()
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
}
