//! A small JSON writer. The app's tests have no JSON crate, and the harness
//! must not add one.
use std::fmt::Write;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Json {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

/// An object from `key => value` pairs, in the written order.
macro_rules! obj {
    ($($k:expr => $v:expr),* $(,)?) => {
        $crate::json::Json::Obj(vec![$((($k).to_string(), $crate::json::Json::from($v))),*])
    };
}
pub(crate) use obj;

/// A metric the engine cannot provide: null with the reason, never a guess.
pub fn unavailable(reason: &str) -> Json {
    obj! { "value" => Json::Null, "reason" => reason }
}

impl Json {
    pub fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Int(i) => write!(out, "{i}").unwrap(),
            // JSON has no NaN. A string keeps a non-finite reading visible.
            Json::Num(x) if !x.is_finite() => write!(out, "\"non-finite: {x}\"").unwrap(),
            Json::Num(x) => write!(out, "{x}").unwrap(),
            Json::Str(s) => string(s, out),
            Json::Arr(v) => {
                out.push('[');
                for (i, x) in v.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    x.write(out);
                }
                out.push(']');
            }
            Json::Obj(v) => {
                out.push('{');
                for (i, (k, x)) in v.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    string(k, out);
                    out.push(':');
                    x.write(out);
                }
                out.push('}');
            }
        }
    }

    pub fn text(&self) -> String {
        let mut s = String::new();
        self.write(&mut s);
        s.push('\n');
        s
    }
}

fn string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => write!(out, "\\u{:04x}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
}

macro_rules! from {
    ($($t:ty => |$x:ident| $e:expr),* $(,)?) => {
        $(impl From<$t> for Json { fn from($x: $t) -> Json { $e } })*
    };
}
from! {
    bool => |x| Json::Bool(x),
    u8 => |x| Json::Int(x.into()),
    u32 => |x| Json::Int(x.into()),
    u64 => |x| Json::Int(x.try_into().expect("count fits i64")),
    usize => |x| Json::Int(x.try_into().expect("count fits i64")),
    f32 => |x| Json::Num(x.into()),
    f64 => |x| Json::Num(x),
    &str => |x| Json::Str(x.into()),
    String => |x| Json::Str(x),
}

impl<T: Into<Json>> From<Vec<T>> for Json {
    fn from(v: Vec<T>) -> Json {
        Json::Arr(v.into_iter().map(Into::into).collect())
    }
}

impl<T: Into<Json>, const N: usize> From<[T; N]> for Json {
    fn from(v: [T; N]) -> Json {
        Json::Arr(v.into_iter().map(Into::into).collect())
    }
}

impl<T: Into<Json>> From<Option<T>> for Json {
    fn from(v: Option<T>) -> Json {
        v.map_or(Json::Null, Into::into)
    }
}

pub fn self_check() {
    let j = obj! { "a\"\n" => [1u32, 2], "n" => f64::NAN, "x" => 0.5f64, "z" => None::<u32> };
    assert_eq!(
        j.text(),
        "{\"a\\\"\\u000a\":[1,2],\"n\":\"non-finite: NaN\",\"x\":0.5,\"z\":null}\n"
    );
}
