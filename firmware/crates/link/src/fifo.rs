//! A fixed-capacity queue of `Copy` items.

#[derive(Clone, Copy, Debug)]
pub struct Fifo<T, const N: usize> {
    items: [Option<T>; N],
    head: usize,
    len: usize,
}

impl<T: Copy, const N: usize> Default for Fifo<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Copy, const N: usize> Fifo<T, N> {
    pub const fn new() -> Self {
        Fifo {
            items: [None; N],
            head: 0,
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Appends `item`; when full, drops the oldest item to make room.
    pub fn push(&mut self, item: T) {
        debug_assert!(self.len < N, "Fifo overflow");
        if self.len == N {
            self.pop();
        }
        self.items[(self.head + self.len) % N] = Some(item);
        self.len += 1;
    }

    pub fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        let item = self.items[self.head].take();
        self.head = (self.head + 1) % N;
        self.len -= 1;
        item
    }

    pub fn front(&self) -> Option<&T> {
        self.get(0)
    }

    pub fn back(&self) -> Option<&T> {
        self.len.checked_sub(1).and_then(|i| self.get(i))
    }

    pub fn back_mut(&mut self) -> Option<&mut T> {
        let i = self.len.checked_sub(1)?;
        self.items[(self.head + i) % N].as_mut()
    }

    pub fn get(&self, i: usize) -> Option<&T> {
        if i < self.len {
            self.items[(self.head + i) % N].as_ref()
        } else {
            None
        }
    }
}
