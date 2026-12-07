//! Small caches of pictures and tables.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Weak};

/// A key that is a shared value's address. It holds the allocation, so no
/// other value can be given that address while the key lives, but not the
/// value: a picture it names is still let go of when nobody else holds it.
pub struct PtrKey<T>(Weak<T>);

impl<T> PtrKey<T> {
    pub fn of(a: &Arc<T>) -> Self {
        PtrKey(Arc::downgrade(a))
    }

    /// Whether the value is still held by someone.
    pub fn alive(&self) -> bool {
        self.0.strong_count() > 0
    }
}

impl<T> PartialEq for PtrKey<T> {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

impl<T> Eq for PtrKey<T> {}

impl<T> Hash for PtrKey<T> {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.0.as_ptr().hash(h);
    }
}

/// A map of at most `MOST` entries that starts afresh when full: what filled
/// it is mostly of a size or a look no longer used.
pub struct Capped<K, V, const MOST: usize> {
    map: HashMap<K, V>,
}

impl<K, V, const MOST: usize> Default for Capped<K, V, MOST> {
    fn default() -> Self {
        Self { map: HashMap::new() }
    }
}

impl<K: Hash + Eq, V, const MOST: usize> Capped<K, V, MOST> {
    pub fn get<Q: Hash + Eq + ?Sized>(&self, k: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        self.map.get(k)
    }

    pub fn insert(&mut self, k: K, v: V) {
        if self.map.len() >= MOST {
            self.map.clear();
        }
        self.map.insert(k, v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key keeps its address its own: a value made after the first is let
    /// go of never matches it, even at the same place in memory.
    #[test]
    fn a_pointer_key_is_never_shared_by_a_later_value() {
        let first = Arc::new([0u8; 64]);
        let key = PtrKey::of(&first);
        assert!(key == PtrKey::of(&first));
        drop(first);
        assert!(!key.alive());
        let later: Vec<_> = (0..64).map(|_| Arc::new([0u8; 64])).collect();
        assert!(later.iter().all(|a| PtrKey::of(a) != key));
    }

    #[test]
    fn a_full_cache_starts_afresh() {
        let mut c: Capped<u32, u32, 2> = Capped::default();
        c.insert(1, 1);
        c.insert(2, 2);
        assert_eq!(c.get(&1), Some(&1));
        c.insert(3, 3);
        assert_eq!((c.get(&1), c.get(&3)), (None, Some(&3)));
    }
}
