//! Compact bitset with rank/select support for filtered history rows.

use std::sync::Arc;

const BLOCK_WORDS: usize = 8; // 512 bits per rank entry
const BLOCK_BITS: u64 = (BLOCK_WORDS * 64) as u64;

#[derive(Debug, Clone, Default)]
pub(crate) struct RowBitset {
    /// Chunks of [`BLOCK_WORDS`] words. Appending to a shared bitset copies only
    /// the last 64-byte chunk instead of the whole history bitmap.
    blocks: Vec<Arc<[u64; BLOCK_WORDS]>>,
    /// Cumulative set-bit count at the start of each block.
    rank: Vec<u64>,
    matching: u64,
    rows: u64,
}

impl RowBitset {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(rows: u64) -> Self {
        let blocks = usize::try_from(rows.saturating_add(BLOCK_BITS - 1) / BLOCK_BITS).unwrap_or(0);
        Self {
            blocks: Vec::with_capacity(blocks),
            rank: Vec::with_capacity(blocks),
            matching: 0,
            rows: 0,
        }
    }

    pub fn len(&self) -> u64 {
        self.rows
    }

    pub fn count(&self) -> u64 {
        self.matching
    }

    pub fn push(&mut self, value: bool) {
        let bit = self.rows;
        let block_index = usize::try_from(bit / BLOCK_BITS).unwrap_or(usize::MAX);
        if block_index == self.blocks.len() {
            self.rank.push(self.matching);
            self.blocks.push(Arc::new([0; BLOCK_WORDS]));
        }
        if value {
            let word = usize::try_from((bit % BLOCK_BITS) / 64).unwrap_or(0);
            let block = Arc::make_mut(&mut self.blocks[block_index]);
            block[word] |= 1_u64 << (bit % 64);
            self.matching += 1;
        }
        self.rows += 1;
    }

    #[cfg(test)]
    pub fn get(&self, row: u64) -> bool {
        let block = usize::try_from(row / BLOCK_BITS)
            .ok()
            .and_then(|index| self.blocks.get(index));
        block.is_some_and(|block| {
            let word = usize::try_from((row % BLOCK_BITS) / 64).unwrap_or(0);
            block[word] & (1_u64 << (row % 64)) != 0
        })
    }

    /// Returns the row of the `index`-th set bit (zero based).
    pub fn select(&self, index: u64) -> Option<u64> {
        if index >= self.matching {
            return None;
        }
        let block = self
            .rank
            .partition_point(|count| *count <= index)
            .saturating_sub(1);
        let mut remaining = index - self.rank[block];
        for (word_index, word) in self.blocks[block].iter().enumerate() {
            let count = u64::from(word.count_ones());
            if remaining < count {
                let bit = select_in_word(*word, remaining);
                return Some((block as u64 * BLOCK_BITS) + (word_index as u64 * 64) + bit);
            }
            remaining -= count;
        }
        None
    }

    /// Appends the selected rows to `out`.
    pub fn select_into(&self, start: u64, limit: usize, out: &mut Vec<u64>) {
        let end = start.saturating_add(limit as u64).min(self.matching);
        for index in start..end {
            if let Some(row) = self.select(index) {
                out.push(row);
            }
        }
    }
}

fn select_in_word(word: u64, mut index: u64) -> u64 {
    let mut word = word;
    loop {
        let bit = word.trailing_zeros() as u64;
        if index == 0 {
            return bit;
        }
        index -= 1;
        word &= word - 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(values: &[bool]) -> RowBitset {
        let mut bits = RowBitset::new();
        for value in values {
            bits.push(*value);
        }
        bits
    }

    #[test]
    fn select_finds_rows_across_rank_blocks() {
        let mut values = vec![false; 1_500];
        for index in [0, 1, 63, 64, 511, 512, 1_001, 1_234] {
            values[index] = true;
        }
        let bits = rows(&values);
        assert_eq!(bits.count(), 8);
        for (index, expected) in [0, 1, 63, 64, 511, 512, 1_001, 1_234]
            .into_iter()
            .enumerate()
        {
            assert_eq!(bits.select(index as u64), Some(expected as u64));
        }
        assert_eq!(bits.select(8), None);
    }

    #[test]
    fn get_and_push_handle_word_boundaries() {
        let bits = rows(&[true, false, true]);
        assert!(bits.get(0));
        assert!(!bits.get(1));
        assert!(bits.get(2));
        assert!(!bits.get(3));
        assert_eq!(bits.count(), 2);
    }

    #[test]
    fn select_into_stops_at_the_end() {
        let bits = rows(&[true, false, true, true]);
        let mut out = Vec::new();
        bits.select_into(1, 10, &mut out);
        assert_eq!(out, vec![2, 3]);
    }

    #[test]
    fn appending_to_a_snapshot_keeps_the_snapshot_intact() {
        let mut bits = rows(&[true, false]);
        let snapshot = bits.clone();
        for _ in 0..1_000 {
            bits.push(true);
        }
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot.count(), 1);
        assert_eq!(snapshot.select(0), Some(0));
        assert_eq!(bits.len(), 1_002);
        assert_eq!(bits.count(), 1_001);
        assert_eq!(bits.select(1_000), Some(1_001));
    }
}
