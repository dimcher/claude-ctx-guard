use crate::bigint::BigInt;
use crate::Crash;
use ctx_guard_common::pyjson::{float_repr, Value};
use std::collections::HashMap;
use std::hash::Hash;

/// A dict key as Python hashes it: `1`, `1.0` and `True` are one key, every JSON `NaN` is one key.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Norm {
    Str(String),
    Int(String),
    Float(u64),
    NaN,
    None,
}

/// A hashable JSON value with the text `json.dumps` writes for it as an object key.
#[derive(Clone, Debug)]
pub struct Key {
    pub norm: Norm,
    pub text: String,
}

impl Key {
    /// `dict[value]`: a list or a dict is unhashable and raises.
    pub fn of(value: &Value) -> Result<Key, Crash> {
        let (norm, text) = match value {
            Value::Str(text) => (Norm::Str(text.clone()), text.clone()),
            Value::Int(digits) => {
                let canonical = BigInt::parse(digits).ok_or(Crash)?.to_string();
                (Norm::Int(canonical), digits.clone())
            }
            Value::Float(number) => (float_norm(*number), float_repr(*number)),
            Value::Bool(flag) => (
                Norm::Int(if *flag { "1" } else { "0" }.to_string()),
                if *flag { "true" } else { "false" }.to_string(),
            ),
            Value::Null => (Norm::None, "null".to_string()),
            Value::List(_) | Value::Dict(_) => return Err(Crash),
        };
        Ok(Key { norm, text })
    }
}

fn float_norm(number: f64) -> Norm {
    if number.is_nan() {
        return Norm::NaN;
    }
    if number.is_finite() && number.fract() == 0.0 {
        if let Some(whole) = BigInt::from_f64_trunc(number) {
            return Norm::Int(whole.to_string());
        }
    }
    Norm::Float(number.to_bits())
}

/// A dict that keeps insertion order, like Python's.
pub struct OrderedMap<K, V> {
    index: HashMap<K, usize>,
    entries: Vec<(K, V)>,
}

impl<K: Hash + Eq + Clone, V> Default for OrderedMap<K, V> {
    fn default() -> Self {
        OrderedMap {
            index: HashMap::new(),
            entries: Vec::new(),
        }
    }
}

impl<K: Hash + Eq + Clone, V> OrderedMap<K, V> {
    pub fn get(&self, key: &K) -> Option<&V> {
        self.index.get(key).map(|at| &self.entries[*at].1)
    }

    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        match self.index.get(key) {
            Some(at) => Some(&mut self.entries[*at].1),
            None => None,
        }
    }

    /// `d[key] = value`: an existing key keeps its place.
    pub fn insert(&mut self, key: K, value: V) {
        match self.index.get(&key) {
            Some(at) => self.entries[*at].1 = value,
            None => {
                self.index.insert(key.clone(), self.entries.len());
                self.entries.push((key, value));
            }
        }
    }

    pub fn or_insert_with(&mut self, key: K, make: impl FnOnce() -> V) -> &mut V {
        let at = match self.index.get(&key) {
            Some(at) => *at,
            None => {
                self.index.insert(key.clone(), self.entries.len());
                self.entries.push((key, make()));
                self.entries.len() - 1
            }
        };
        &mut self.entries[at].1
    }

    pub fn iter(&self) -> impl Iterator<Item = &(K, V)> {
        self.entries.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut (K, V)> {
        self.entries.iter_mut()
    }
}

/// A stable merge sort that takes a right item first only when it is strictly less, as
/// `list.sort` does. Unlike `sort_by` it never panics on a comparison that is not a total order.
pub fn stable_sort<T: Clone>(items: &mut Vec<T>, less: &impl Fn(&T, &T) -> bool) {
    if items.len() < 2 {
        return;
    }
    let right = items.split_off(items.len() / 2);
    let mut left = std::mem::take(items);
    let mut right = right;
    stable_sort(&mut left, less);
    stable_sort(&mut right, less);
    *items = merge(left, right, less);
}

fn merge<T>(left: Vec<T>, right: Vec<T>, less: &impl Fn(&T, &T) -> bool) -> Vec<T> {
    let mut out = Vec::with_capacity(left.len() + right.len());
    let mut left = left.into_iter().peekable();
    let mut right = right.into_iter().peekable();
    while let (Some(l), Some(r)) = (left.peek(), right.peek()) {
        if less(r, l) {
            out.extend(right.next());
        } else {
            out.extend(left.next());
        }
    }
    out.extend(left);
    out.extend(right);
    out
}

#[cfg(test)]
mod tests {
    use super::{stable_sort, Key, Norm};
    use ctx_guard_common::pyjson::Value;

    #[test]
    fn one_true_and_one_point_zero_are_the_same_key() {
        let one = Key::of(&Value::Int("1".into())).ok().unwrap().norm;
        let truth = Key::of(&Value::Bool(true)).ok().unwrap().norm;
        let float = Key::of(&Value::Float(1.0)).ok().unwrap().norm;
        assert_eq!(one, truth);
        assert_eq!(one, float);
        assert_eq!(
            Key::of(&Value::Float(f64::NAN)).ok().unwrap().norm,
            Norm::NaN
        );
        assert!(Key::of(&Value::List(vec![])).is_err());
    }

    #[test]
    fn sort_keeps_equal_items_in_order() {
        let mut items = vec![(2, 'a'), (1, 'b'), (2, 'c'), (1, 'd')];
        stable_sort(&mut items, &|a: &(i32, char), b: &(i32, char)| a.0 < b.0);
        assert_eq!(items, vec![(1, 'b'), (1, 'd'), (2, 'a'), (2, 'c')]);
    }
}
