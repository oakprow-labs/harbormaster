use std::collections::{BTreeMap, HashMap};

/// The most entries of each kind that are remembered for a run.
const LIMIT: usize = 1000;

/// A map that forgets the entry put in longest ago when it is full.
pub(crate) struct Seen<V> {
    entries: HashMap<u64, (u64, V)>,
    by_age: BTreeMap<u64, u64>,
    next: u64,
}

impl<V> Default for Seen<V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            by_age: BTreeMap::new(),
            next: 0,
        }
    }
}

impl<V> Seen<V> {
    pub fn get(&self, key: u64) -> Option<&V> {
        self.entries.get(&key).map(|(_, value)| value)
    }

    pub fn remove(&mut self, key: u64) -> Option<V> {
        let (age, value) = self.entries.remove(&key)?;
        self.by_age.remove(&age);
        Some(value)
    }

    /// Says whether another entry was forgotten to make room.
    pub fn insert(&mut self, key: u64, value: V) -> bool {
        self.remove(key);
        let full = self.entries.len() >= LIMIT;
        if full && let Some((_, oldest)) = self.by_age.pop_first() {
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, (self.next, value));
        self.by_age.insert(self.next, key);
        self.next += 1;
        full
    }
}
