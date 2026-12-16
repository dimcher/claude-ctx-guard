use crate::Crash;
use ctx_guard_common::pyjson::{dumps, indented_chunks, Value};
pub use ctx_guard_common::surrogates::restore_surrogates;

/// How many containers deep `json.dumps` can go from a request handler before it raises.
pub const OUTPUT_DEPTH: usize = 9996;
/// How many containers deep `json.dump` into config.json can go before it raises.
pub const CONFIG_DUMP_DEPTH: usize = 985;

/// `json.dumps(value, indent=2)`.
pub fn indented(value: &Value) -> Result<String, Crash> {
    let chunks = indented_chunks(value, "  ", true, OUTPUT_DEPTH);
    if chunks.too_deep {
        return Err(Crash);
    }
    Ok(restore_surrogates(&chunks.pieces.concat()))
}

/// `json.dumps(value)` with the default separators.
pub fn compact(value: &Value) -> Result<String, Crash> {
    if depth(value) > OUTPUT_DEPTH {
        return Err(Crash);
    }
    Ok(restore_surrogates(&dumps(value, true)))
}

fn depth(value: &Value) -> usize {
    let mut deepest = 0;
    let mut stack = vec![(value, 1usize)];
    while let Some((value, level)) = stack.pop() {
        let children: Box<dyn Iterator<Item = &Value>> = match value {
            Value::List(items) => Box::new(items.iter()),
            Value::Dict(pairs) => Box::new(pairs.iter().map(|(_, v)| v)),
            _ => continue,
        };
        deepest = deepest.max(level);
        stack.extend(children.map(|child| (child, level + 1)));
    }
    deepest
}

#[cfg(test)]
mod tests {
    use super::{compact, restore_surrogates};
    use crate::jsonl::SURROGATE_BASE;
    use ctx_guard_common::pyjson::Value;

    #[test]
    fn writes_a_place_holder_back_as_its_surrogate() {
        let held = char::from_u32(SURROGATE_BASE + 0x5).unwrap();
        let text = compact(&Value::Str(format!("a{held}"))).ok().unwrap();
        assert_eq!(text, "\"a\\ud805\"");
        assert_eq!(restore_surrogates("\\\\udbfe\\udc00"), "\\\\udbfe\\udc00");
    }

    #[test]
    fn refuses_output_nested_too_deep() {
        let checked = std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(|| {
                let mut value = Value::List(vec![]);
                for _ in 0..9995 {
                    value = Value::List(vec![value]);
                }
                let fits = compact(&value).is_ok();
                let deeper = compact(&Value::List(vec![value])).is_err();
                fits && deeper
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(checked);
    }
}
