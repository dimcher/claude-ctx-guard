use ctx_guard_common::pyjson::Value;

/// Python `==` on parsed JSON. `True == 1 == 1.0`, dict order does not count, and a NaN equals
/// itself: the merge compares each float with the very object it was copied from, and Python's
/// containers check identity before value.
pub fn py_eq(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Str(a), Value::Str(b)) => a == b,
        (Value::List(a), Value::List(b)) => lists_equal(a, b),
        (Value::Dict(a), Value::Dict(b)) => dicts_equal(a, b),
        (a, b) => match (number_of(a), number_of(b)) {
            (Some(x), Some(y)) => numbers_equal(&x, &y),
            _ => false,
        },
    }
}

fn lists_equal(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| py_eq(x, y))
}

fn dicts_equal(a: &[(String, Value)], b: &[(String, Value)]) -> bool {
    a.len() == b.len()
        && a.iter().all(|(key, value)| {
            b.iter()
                .find(|(other, _)| other == key)
                .is_some_and(|(_, other)| py_eq(value, other))
        })
}

enum Number {
    Integer(String),
    Float(f64),
}

fn number_of(value: &Value) -> Option<Number> {
    match value {
        Value::Bool(flag) => Some(Number::Integer(if *flag { "1" } else { "0" }.to_string())),
        Value::Int(digits) => Some(Number::Integer(digits.clone())),
        Value::Float(number) => Some(Number::Float(*number)),
        _ => None,
    }
}

fn numbers_equal(a: &Number, b: &Number) -> bool {
    match (a, b) {
        (Number::Integer(x), Number::Integer(y)) => x == y,
        (Number::Float(x), Number::Float(y)) => x == y || (x.is_nan() && y.is_nan()),
        (Number::Integer(digits), Number::Float(number))
        | (Number::Float(number), Number::Integer(digits)) => float_equals_int(*number, digits),
    }
}

fn float_equals_int(number: f64, digits: &str) -> bool {
    if !number.is_finite() || number.fract() != 0.0 {
        return false;
    }
    let exact = format!("{number:.0}");
    let exact = if exact == "-0" {
        "0".to_string()
    } else {
        exact
    };
    exact == digits
}

/// Frames `copy.deepcopy` stacks for the deepest path: two per node, scalars and keys included.
pub fn deepcopy_height(value: &Value) -> usize {
    let mut best = 0;
    let mut stack = vec![(value, 1usize)];
    while let Some((node, depth)) = stack.pop() {
        best = best.max(depth);
        push_children(&mut stack, node, depth + 1);
        if matches!(node, Value::Dict(pairs) if !pairs.is_empty()) {
            best = best.max(depth + 1);
        }
    }
    best
}

fn push_children<'v>(stack: &mut Vec<(&'v Value, usize)>, node: &'v Value, depth: usize) {
    match node {
        Value::List(items) => stack.extend(items.iter().map(|item| (item, depth))),
        Value::Dict(pairs) => stack.extend(pairs.iter().map(|(_, item)| (item, depth))),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{deepcopy_height, py_eq};
    use ctx_guard_common::pyjson::parse;

    fn eq(a: &str, b: &str) -> bool {
        py_eq(&parse(a).ok().unwrap(), &parse(b).ok().unwrap())
    }

    #[test]
    fn numbers_compare_across_types_like_python() {
        assert!(eq("[1, true, 0]", "[1.0, 1, -0.0]"));
        assert!(eq("10000000000000000000000", "1e22"));
        assert!(!eq("1", "1.5"));
        assert!(!eq("\"1\"", "1"));
        assert!(eq("NaN", "NaN"));
    }

    #[test]
    fn dict_order_does_not_count() {
        assert!(eq(r#"{"a": 1, "b": 2}"#, r#"{"b": 2, "a": 1}"#));
        assert!(!eq(r#"{"a": 1}"#, r#"{"b": 1}"#));
    }

    #[test]
    fn depths_count_like_the_python_frames() {
        let value = parse(r#"{"x": [[1]]}"#).ok().unwrap();
        assert_eq!(deepcopy_height(&value), 4);
        assert_eq!(deepcopy_height(&parse("[[]]").ok().unwrap()), 2);
    }
}
