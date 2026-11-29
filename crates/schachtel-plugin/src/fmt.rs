//! Value ↔ text callbacks for host parameters, delegating to the core registry so every front end
//! formats values identically.

use std::sync::Arc;

use schachtel_core::PARAMS;

type F2S = Arc<dyn Fn(f32) -> String + Send + Sync>;
type S2F = Arc<dyn Fn(&str) -> Option<f32> + Send + Sync>;
type I2S = Arc<dyn Fn(i32) -> String + Send + Sync>;
type S2I = Arc<dyn Fn(&str) -> Option<i32> + Send + Sync>;

/// Formatter for float registry entry `i`.
pub fn v2s(i: usize) -> F2S {
    Arc::new(move |v| PARAMS[i].format(v))
}

/// Parser for float registry entry `i`.
pub fn s2v(i: usize) -> S2F {
    Arc::new(move |s| PARAMS[i].parse(s))
}

/// Formatter for integer/enum registry entry `i`.
pub fn v2s_int(i: usize) -> I2S {
    Arc::new(move |v| PARAMS[i].format(v as f32))
}

/// Parser for integer/enum registry entry `i`.
pub fn s2v_int(i: usize) -> S2I {
    Arc::new(move |s| PARAMS[i].parse(s).map(|v| v.round() as i32))
}
