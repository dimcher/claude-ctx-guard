use crate::num::{int_text, Num};
use crate::transcript::SURROGATE_BASE;
use crate::Crash;
use ctx_guard_common::bigint::BigInt;
use ctx_guard_common::pyjson::{float_repr, py_float_repr, Value};
use std::cmp::Ordering;
use std::collections::HashMap;

/// A hashable JSON value used as a dict key or set member: what Python's `Counter` and `set`
/// hold. Lists and dicts are not hashable.
#[derive(Clone, Debug)]
pub enum Key {
    None,
    Bool(bool),
    Int(BigInt),
    Float(f64),
    Str(String),
}

impl Key {
    /// The key for a JSON value, or the `TypeError` Python raises for a list or dict.
    pub fn of(value: &Value) -> Result<Key, Crash> {
        match value {
            Value::Null => Ok(Key::None),
            Value::Bool(flag) => Ok(Key::Bool(*flag)),
            Value::Int(digits) => BigInt::parse(digits)
                .map(Key::Int)
                .ok_or(Crash("bad integer")),
            Value::Float(number) => Ok(Key::Float(*number)),
            Value::Str(text) => Ok(Key::Str(text.clone())),
            Value::List(_) | Value::Dict(_) => Err(Crash("unhashable type")),
        }
    }

    pub fn text(text: &str) -> Key {
        Key::Str(text.to_string())
    }

    fn number(&self) -> Option<Num> {
        match self {
            Key::Bool(flag) => Some(Num::small(i64::from(*flag))),
            Key::Int(n) => Some(Num::Int(n.clone())),
            Key::Float(f) => Some(Num::Float(*f)),
            Key::None | Key::Str(_) => None,
        }
    }

    pub fn is_str(&self) -> bool {
        matches!(self, Key::Str(_))
    }

    /// `a == b` as a dict or set lookup sees it. Every NaN read from JSON is the same object, so
    /// a NaN key finds a NaN key.
    pub fn same_key(&self, other: &Key) -> bool {
        if let (Key::Float(a), Key::Float(b)) = (self, other) {
            if a.is_nan() && b.is_nan() {
                return true;
            }
        }
        self.equals(other)
    }

    /// Python `a == b`, where NaN equals nothing.
    pub fn equals(&self, other: &Key) -> bool {
        match (self, other) {
            (Key::None, Key::None) => true,
            (Key::Str(a), Key::Str(b)) => a == b,
            _ => match (self.number(), other.number()) {
                (Some(a), Some(b)) => a.compare(&b) == Some(Ordering::Equal),
                _ => false,
            },
        }
    }

    /// Python `a < b` for two keys of one kind; a str against a number raises `TypeError`.
    pub fn less(&self, other: &Key) -> Result<bool, Crash> {
        if let (Key::Str(a), Key::Str(b)) = (self, other) {
            return Ok(py_str_cmp(a, b) == Ordering::Less);
        }
        match (self.number(), other.number()) {
            (Some(a), Some(b)) => Ok(a.lt(&b)),
            _ => Err(Crash("'<' not supported between these types")),
        }
    }

    /// `format(key, width)`: text is padded on the right, numbers on the left.
    pub fn padded(&self, width: usize) -> Result<String, Crash> {
        let shown = self.shown()?;
        Ok(match self {
            Key::Str(_) => format!("{shown:<width$}"),
            _ => format!("{shown:>width$}"),
        })
    }

    fn shown(&self) -> Result<String, Crash> {
        Ok(match self {
            Key::None => "None".to_string(),
            Key::Bool(flag) => i64::from(*flag).to_string(),
            Key::Int(n) => int_text(n)?,
            Key::Float(f) => py_float_repr(*f),
            Key::Str(text) => text.clone(),
        })
    }

    /// The key as a JSON value.
    pub fn to_value(&self) -> Result<Value, Crash> {
        Ok(match self {
            Key::None => Value::Null,
            Key::Bool(flag) => Value::Bool(*flag),
            Key::Int(n) => Value::Int(int_text(n)?),
            Key::Float(f) => Value::Float(*f),
            Key::Str(text) => Value::Str(text.clone()),
        })
    }

    /// The text `json.dumps` writes for the key as a dict key.
    pub fn json_key(&self) -> Result<String, Crash> {
        Ok(match self {
            Key::None => "null".to_string(),
            Key::Bool(flag) => flag.to_string(),
            Key::Int(n) => int_text(n)?,
            Key::Float(f) => float_repr(*f),
            Key::Str(text) => text.clone(),
        })
    }
}

/// The code point Python holds for a char; a place-holder stands for its lone surrogate.
fn python_code_point(c: char) -> u32 {
    let code = c as u32;
    if (SURROGATE_BASE..SURROGATE_BASE + 0x800).contains(&code) {
        return 0xD800 + code - SURROGATE_BASE;
    }
    code
}

/// Python's str order: code point by code point.
pub fn py_str_cmp(a: &str, b: &str) -> Ordering {
    a.chars()
        .map(python_code_point)
        .cmp(b.chars().map(python_code_point))
}

/// Keys in first-seen order with Python's key equality; string keys are found by hash.
#[derive(Default)]
struct KeyIndex {
    strings: HashMap<String, usize>,
    others: Vec<usize>,
}

impl KeyIndex {
    fn find(&self, keys: &[Option<Key>], key: &Key) -> Option<usize> {
        if let Key::Str(text) = key {
            return self.strings.get(text).copied();
        }
        self.others
            .iter()
            .copied()
            .find(|&slot| keys[slot].as_ref().is_some_and(|known| known.same_key(key)))
    }

    fn note(&mut self, key: &Key, slot: usize) {
        match key {
            Key::Str(text) => {
                self.strings.insert(text.clone(), slot);
            }
            _ => self.others.push(slot),
        }
    }

    fn forget(&mut self, key: &Key, slot: usize) {
        match key {
            Key::Str(text) => {
                self.strings.remove(text);
            }
            _ => self.others.retain(|&known| known != slot),
        }
    }
}

/// A `collections.Counter` of character counts.
#[derive(Default)]
pub struct Counter {
    keys: Vec<Option<Key>>,
    counts: Vec<u64>,
    index: KeyIndex,
}

impl Counter {
    /// `counter[key] += amount`; an equal key seen before keeps its first spelling.
    pub fn add(&mut self, key: Key, amount: u64) {
        match self.index.find(&self.keys, &key) {
            Some(slot) => self.counts[slot] += amount,
            None => {
                self.index.note(&key, self.keys.len());
                self.keys.push(Some(key));
                self.counts.push(amount);
            }
        }
    }

    /// `counter.update(other)`.
    pub fn update(&mut self, other: &Counter) {
        for (key, count) in other.items() {
            self.add(key.clone(), count);
        }
    }

    pub fn get(&self, key: &Key) -> u64 {
        self.index
            .find(&self.keys, key)
            .map_or(0, |slot| self.counts[slot])
    }

    pub fn items(&self) -> impl Iterator<Item = (&Key, u64)> {
        self.keys
            .iter()
            .zip(&self.counts)
            .filter_map(|(key, count)| key.as_ref().map(|key| (key, *count)))
    }

    /// `most_common()`: biggest count first, ties in insertion order.
    pub fn most_common(&self) -> Vec<(Key, u64)> {
        let mut items: Vec<(Key, u64)> = self.items().map(|(k, c)| (k.clone(), c)).collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.1));
        items
    }
}

/// A Python `set` of keys. Iteration is in insertion order, where Python's order follows hashes.
#[derive(Default)]
pub struct KeySet {
    keys: Vec<Option<Key>>,
    index: KeyIndex,
    len: usize,
}

impl KeySet {
    pub fn insert(&mut self, key: Key) {
        if self.index.find(&self.keys, &key).is_some() {
            return;
        }
        self.index.note(&key, self.keys.len());
        self.keys.push(Some(key));
        self.len += 1;
    }

    pub fn discard(&mut self, key: &Key) {
        if let Some(slot) = self.index.find(&self.keys, key) {
            if let Some(known) = self.keys[slot].take() {
                self.index.forget(&known, slot);
                self.len -= 1;
            }
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &Key> {
        self.keys.iter().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::{py_str_cmp, Counter, Key, KeySet};
    use crate::transcript::SURROGATE_BASE;
    use ctx_guard_common::bigint::BigInt;
    use std::cmp::Ordering;

    fn int(value: i64) -> Key {
        Key::Int(BigInt::from_i64(value))
    }

    #[test]
    fn equal_numbers_share_one_counter_slot_and_keep_the_first_spelling() {
        let mut counter = Counter::default();
        counter.add(int(1), 2);
        counter.add(Key::Float(1.0), 3);
        counter.add(Key::Bool(true), 4);
        let items = counter.most_common();
        assert_eq!(items.len(), 1);
        assert!(matches!(items[0].0, Key::Int(_)));
        assert_eq!(items[0].1, 9);
    }

    #[test]
    fn nan_keys_find_each_other_but_are_not_equal() {
        let mut counter = Counter::default();
        counter.add(Key::Float(f64::NAN), 1);
        counter.add(Key::Float(f64::NAN), 1);
        assert_eq!(counter.most_common().len(), 1);
        assert!(!Key::Float(f64::NAN).equals(&Key::Float(f64::NAN)));
    }

    #[test]
    fn most_common_keeps_ties_in_insertion_order() {
        let mut counter = Counter::default();
        counter.add(Key::text("b"), 1);
        counter.add(Key::text("a"), 5);
        counter.add(Key::text("c"), 1);
        let names: Vec<String> = counter
            .most_common()
            .iter()
            .map(|(k, _)| k.json_key().unwrap())
            .collect();
        assert_eq!(names, ["a", "b", "c"]);
    }

    #[test]
    fn a_set_drops_an_equal_number() {
        let mut set = KeySet::default();
        set.insert(int(1));
        set.discard(&Key::Bool(true));
        assert!(set.is_empty());
        set.insert(Key::text("x"));
        set.insert(Key::text("x"));
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn a_held_surrogate_sorts_where_its_code_point_is() {
        let held = char::from_u32(SURROGATE_BASE).unwrap().to_string();
        assert_eq!(py_str_cmp(&held, "\u{E000}"), Ordering::Less);
        assert_eq!(py_str_cmp(&held, "\u{D7FF}"), Ordering::Greater);
    }

    #[test]
    fn numbers_pad_on_the_left_and_text_on_the_right() {
        assert_eq!(Key::Bool(true).padded(4).unwrap(), "   1");
        assert_eq!(Key::Float(1.5).padded(5).unwrap(), "  1.5");
        assert_eq!(Key::text("ab").padded(4).unwrap(), "ab  ");
    }

    #[test]
    fn json_keys_follow_python() {
        assert_eq!(Key::Bool(true).json_key().unwrap(), "true");
        assert_eq!(Key::Float(f64::NAN).json_key().unwrap(), "NaN");
        assert_eq!(Key::Float(1.5).json_key().unwrap(), "1.5");
        assert_eq!(int(5).json_key().unwrap(), "5");
    }

    #[test]
    fn str_and_number_do_not_compare() {
        assert!(Key::text("a").less(&int(1)).is_err());
        assert!(int(1).less(&Key::Float(1.5)).unwrap());
    }
}
