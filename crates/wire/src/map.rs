use std::collections::HashMap;
use std::ops::{Index, IndexMut};

use crate::Resource;
use crate::client::ObjectKey;

/// Per-object state, keyed by the object's handle.
///
/// Indexing panics when the object has no entry; an entry is expected to be
/// inserted when the object is created and removed in its `destroyed` hook.
pub struct ObjectMap<I, T> {
    map: HashMap<ObjectKey, (I, T)>,
}

impl<I, T> Default for ObjectMap<I, T> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
        }
    }
}

impl<I: Resource, T> ObjectMap<I, T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Nothing is kept for an object that is dead already, as one made
    /// for a client that is on its way out is: its `destroyed` hook never
    /// runs, and the entry would stay for good.
    pub fn insert(&mut self, object: &I, value: T) -> Option<T> {
        if !object.object().is_alive() {
            return None;
        }
        let old = self
            .map
            .insert(object.object().key(), (object.clone(), value));
        old.map(|(_, value)| value)
    }

    pub fn remove(&mut self, object: &I) -> Option<T> {
        let old = self.map.remove(&object.object().key());
        old.map(|(_, value)| value)
    }

    pub fn get(&self, object: &I) -> Option<&T> {
        self.map.get(&object.object().key()).map(|(_, value)| value)
    }

    pub fn get_mut(&mut self, object: &I) -> Option<&mut T> {
        let entry = self.map.get_mut(&object.object().key());
        entry.map(|(_, value)| value)
    }

    pub fn contains(&self, object: &I) -> bool {
        self.map.contains_key(&object.object().key())
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// The handles of all objects that have an entry, in no particular
    /// order.
    pub fn handles(&self) -> Vec<I> {
        self.map
            .values()
            .map(|(handle, _)| handle.clone())
            .collect()
    }

    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.map.values().map(|(_, value)| value)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.map.values_mut().map(|(_, value)| value)
    }
}

impl<I: Resource, T> Index<&I> for ObjectMap<I, T> {
    type Output = T;

    fn index(&self, object: &I) -> &T {
        self.get(object)
            .unwrap_or_else(|| panic!("no state for {:?}", object.object()))
    }
}

impl<I: Resource, T> IndexMut<&I> for ObjectMap<I, T> {
    fn index_mut(&mut self, object: &I) -> &mut T {
        self.get_mut(object)
            .unwrap_or_else(|| panic!("no state for {:?}", object.object()))
    }
}
