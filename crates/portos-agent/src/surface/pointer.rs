//! JSON Pointers (RFC 6901) into a surface's data model: `updateDataModel`
//! sets and deletes with them, and `@path` bindings read with them.

use serde_json::{Map, Value};

/// Whether `path` is a JSON Pointer: empty, or `/`-separated tokens whose
/// `~` is always `~0` or `~1`.
#[must_use]
pub fn valid(path: &str) -> bool {
    (path.is_empty() || path.starts_with('/')) && tokens(path).is_some()
}

/// The unescaped tokens of a pointer; `None` when it is malformed.
fn tokens(path: &str) -> Option<Vec<String>> {
    if path.is_empty() {
        return Some(Vec::new());
    }
    path.strip_prefix('/')?
        .split('/')
        .map(|t| {
            let mut out = String::with_capacity(t.len());
            let mut chars = t.chars();
            while let Some(c) = chars.next() {
                if c == '~' {
                    match chars.next() {
                        Some('0') => out.push('~'),
                        Some('1') => out.push('/'),
                        _ => return None,
                    }
                } else {
                    out.push(c);
                }
            }
            Some(out)
        })
        .collect()
}

/// The value at `path`, if there is one.
#[must_use]
pub fn get<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut at = root;
    for token in tokens(path)? {
        at = match at {
            Value::Object(o) => o.get(&token)?,
            Value::Array(a) => a.get(index(&token)?)?,
            _ => return None,
        };
    }
    Some(at)
}

fn index(token: &str) -> Option<usize> {
    // No leading zeros, as RFC 6901 says.
    if token.is_empty() || (token.len() > 1 && token.starts_with('0')) || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    token.parse().ok()
}

/// Sets the value at `path` (`null` deletes it), creating missing objects on
/// the way. The root (`""` or `"/"`) must stay an object: a null clears it.
///
/// # Errors
/// Why the path cannot be set, as the end of a sentence.
pub fn set(root: &mut Value, path: &str, value: Value) -> Result<(), String> {
    if path.is_empty() || path == "/" {
        *root = match value {
            Value::Null => Value::Object(Map::new()),
            Value::Object(o) => Value::Object(o),
            _ => return Err("must set the whole model to an object".into()),
        };
        return Ok(());
    }
    let mut tokens = tokens(path).ok_or("is not a JSON Pointer")?;
    let last = tokens.pop().ok_or("is not a JSON Pointer")?;
    let mut at = root;
    for token in tokens {
        at = match at {
            Value::Object(o) => o.entry(token).or_insert_with(|| Value::Object(Map::new())),
            Value::Array(a) => a.get_mut(index(&token).ok_or("indexes a list with a name")?).ok_or("indexes past the end of a list")?,
            _ => return Err("goes through a value that is not an object or a list".into()),
        };
        if at.is_null() {
            *at = Value::Object(Map::new());
        }
    }
    match at {
        Value::Object(o) => {
            if value.is_null() {
                o.remove(&last);
            } else {
                o.insert(last, value);
            }
        }
        Value::Array(a) => {
            if last == "-" {
                if !value.is_null() {
                    a.push(value);
                }
                return Ok(());
            }
            let i = index(&last).ok_or("indexes a list with a name")?;
            if value.is_null() {
                if i < a.len() {
                    a.remove(i);
                }
            } else if i < a.len() {
                a[i] = value;
            } else if i == a.len() {
                a.push(value);
            } else {
                return Err("indexes past the end of a list".into());
            }
        }
        _ => return Err("goes through a value that is not an object or a list".into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use serde_json::json;

    use super::*;

    #[test]
    fn checks_pointers() {
        for ok in ["", "/", "/a", "/a/0", "/a~1b/c~0d", "/ "] {
            assert!(valid(ok), "{ok:?}");
        }
        for bad in ["a", "a/b", "/a~2", "/a~"] {
            assert!(!valid(bad), "{bad:?}");
        }
    }

    #[test]
    fn reads() {
        let v = json!({"a": {"b": [10, {"c": "x"}]}, "d/e": 1, "f~g": 2});
        assert_eq!(get(&v, "/a/b/0"), Some(&json!(10)));
        assert_eq!(get(&v, "/a/b/1/c"), Some(&json!("x")));
        assert_eq!(get(&v, "/d~1e"), Some(&json!(1)));
        assert_eq!(get(&v, "/f~0g"), Some(&json!(2)));
        assert_eq!(get(&v, ""), Some(&v));
        assert_eq!(get(&v, "/a/b/01"), None);
        assert_eq!(get(&v, "/a/b/9"), None);
        assert_eq!(get(&v, "/zz"), None);
    }

    #[test]
    fn sets_and_deletes() {
        let mut v = json!({});
        set(&mut v, "/light/status", json!("On")).unwrap();
        assert_eq!(v, json!({"light": {"status": "On"}}));
        set(&mut v, "/items", json!([1])).unwrap();
        set(&mut v, "/items/-", json!(2)).unwrap();
        set(&mut v, "/items/2", json!(3)).unwrap();
        set(&mut v, "/items/0", json!(0)).unwrap();
        assert_eq!(v["items"], json!([0, 2, 3]));
        set(&mut v, "/items/1", Value::Null).unwrap();
        assert_eq!(v["items"], json!([0, 3]));
        set(&mut v, "/light/status", Value::Null).unwrap();
        assert_eq!(v["light"], json!({}));
        assert!(set(&mut v, "/items/9", json!(1)).is_err());
        assert!(set(&mut v, "/items/x", json!(1)).is_err());
        assert!(set(&mut v, "/items/0/deep", json!(1)).is_err());
        assert!(set(&mut v, "/", json!(1)).is_err());
        set(&mut v, "/", json!({"a": 1})).unwrap();
        assert_eq!(v, json!({"a": 1}));
        set(&mut v, "", Value::Null).unwrap();
        assert_eq!(v, json!({}));
    }
}
