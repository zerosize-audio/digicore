//! Port of upstream `src/SpscQueue.h`: a bounded ring that holds `N - 1` entries and counts the
//! pushes it drops. Here it is only ever used from one thread, so it needs no barriers.

/// Bounded FIFO with `N - 1` usable slots.
#[derive(Debug, Clone)]
pub struct SpscQueue<T: Copy + Default, const N: usize> {
    entries: [T; N],
    head: usize,
    tail: usize,
    drops: u32,
}

impl<T: Copy + Default, const N: usize> Default for SpscQueue<T, N> {
    fn default() -> Self {
        const { assert!(N > 1, "queue needs at least two slots") };
        Self {
            entries: [T::default(); N],
            head: 0,
            tail: 0,
            drops: 0,
        }
    }
}

impl<T: Copy + Default, const N: usize> SpscQueue<T, N> {
    fn increment(index: usize) -> usize {
        if index + 1 == N { 0 } else { index + 1 }
    }

    /// Appends `value`; returns `false` (and counts a drop) when full.
    pub fn push(&mut self, value: T) -> bool {
        let next = Self::increment(self.head);
        if next == self.tail {
            self.drops = self.drops.wrapping_add(1);
            return false;
        }
        self.entries[self.head] = value;
        self.head = next;
        true
    }

    /// Removes the oldest entry.
    pub fn pop(&mut self) -> Option<T> {
        if self.tail == self.head {
            return None;
        }
        let value = self.entries[self.tail];
        self.tail = Self::increment(self.tail);
        Some(value)
    }

    pub fn clear(&mut self) {
        self.tail = self.head;
    }

    #[must_use]
    pub fn drops(&self) -> u32 {
        self.drops
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.head == self.tail
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // upstream: tests/clock_sync_test.cpp testQueueOverflow
    #[test]
    fn queue_overflow() {
        let mut queue = SpscQueue::<u32, 4>::default();
        assert!(queue.push(1));
        assert!(queue.push(2));
        assert!(queue.push(3));
        assert!(!queue.push(4));
        assert_eq!(queue.drops(), 1);
        assert_eq!(queue.pop(), Some(1));
        assert!(queue.push(5));
        assert_eq!(queue.pop(), Some(2));
        assert_eq!(queue.pop(), Some(3));
        assert_eq!(queue.pop(), Some(5));
        assert_eq!(queue.pop(), None);
    }
}
