//! Scalar SQL functions: string/unicode, regex, math, date/time, nested/array/struct,
//! and conditional helpers, with strict arity checking, memory-bounded materialization,
//! and return-type inference.
use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::Arc;

use arrow_array::{Array, ArrayRef, Int64Array, ListArray};
use arrow_schema::{DataType, Field, Fields, TimeUnit};
use chrono::format::{Item, StrftimeItems};
use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};
use regex::{Regex, RegexBuilder};

use crate::engine::EngineError;
use crate::sql::BoundExpr;
use crate::sql::expr::EvalCtx;
use crate::sql::value::{
    KeyVal, Val, array_get, cast_val, cmp_non_null, coerce_common, coerce_numeric, date32_to_naive,
    is_integer, naive_to_date32, parse_date32, parse_timestamp_micros, scalar_to_array_checked,
    try_naive_dt_to_ts, ts_to_naive_dt, val_to_string, val_total_eq, vals_to_array,
};

const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;
const MAX_LIST_ELEMS: usize = 20_000_000;
const MAX_REGEX_BYTES: usize = 10 * 1024 * 1024;

fn check_arity(
    name: &str,
    args: &[BoundExpr],
    min: usize,
    max: Option<usize>,
) -> Result<(), EngineError> {
    let n = args.len();
    let ok = n >= min && max.is_none_or(|m| n <= m);
    if !ok {
        let want = match max {
            Some(m) if m == min => format!("{min}"),
            Some(m) => format!("{min}..={m}"),
            None => format!("at least {min}"),
        };
        return Err(EngineError::Plan(format!(
            "function '{name}' expects {want} argument(s), got {n}"
        )));
    }
    Ok(())
}

fn arg<'a>(args: &'a [Val], i: usize, name: &str) -> Result<&'a Val, EngineError> {
    args.get(i).ok_or_else(|| {
        EngineError::Execution(format!("function '{name}' missing argument {}", i + 1))
    })
}

/// Infers the Arrow return type of a scalar function call given its bound arguments,
/// validating argument counts at bind time.
pub fn infer_func_type(name: &str, args: &[BoundExpr]) -> Result<DataType, EngineError> {
    let dt = |i: usize| {
        args.get(i)
            .map(BoundExpr::data_type)
            .unwrap_or(DataType::Null)
    };
    match name {
        // 0-arg functions
        "pi" => {
            check_arity(name, args, 0, Some(0))?;
            Ok(DataType::Float64)
        }
        "current_date" => {
            check_arity(name, args, 0, Some(0))?;
            Ok(DataType::Date32)
        }
        "now" | "current_timestamp" => {
            check_arity(name, args, 0, Some(0))?;
            Ok(DataType::Timestamp(TimeUnit::Microsecond, None))
        }
        // 1-arg text functions
        "lower" | "upper" | "reverse" | "initcap" | "chr" | "typeof" => {
            check_arity(name, args, 1, Some(1))?;
            Ok(DataType::Utf8)
        }
        // 1..=2 arg text functions
        "trim" | "btrim" | "ltrim" | "rtrim" => {
            check_arity(name, args, 1, Some(2))?;
            Ok(DataType::Utf8)
        }
        // 2-arg text functions
        "left" | "right" | "repeat" | "strftime" | "to_char" => {
            check_arity(name, args, 2, Some(2))?;
            Ok(DataType::Utf8)
        }
        // 2..=3 arg text functions
        "substr" | "substring" | "lpad" | "rpad" | "regexp_substr" | "array_to_string" => {
            check_arity(name, args, 2, Some(3))?;
            Ok(DataType::Utf8)
        }
        // 3-arg text functions
        "replace" | "split_part" | "translate" => {
            check_arity(name, args, 3, Some(3))?;
            Ok(DataType::Utf8)
        }
        // 3..=4 arg text functions
        "regexp_replace" | "overlay" => {
            check_arity(name, args, 3, Some(4))?;
            Ok(DataType::Utf8)
        }
        // Variadic text functions
        "concat" => Ok(DataType::Utf8),
        "concat_ws" => {
            check_arity(name, args, 1, None)?;
            Ok(DataType::Utf8)
        }
        // Integer-returning string/array functions
        "length" | "char_length" | "character_length" | "octet_length" | "bit_length" | "ascii"
        | "cardinality" | "array_length" | "array_ndims" => {
            check_arity(name, args, 1, Some(1))?;
            Ok(DataType::Int64)
        }
        "strpos" | "instr" | "position" | "array_position" => {
            check_arity(name, args, 2, Some(2))?;
            Ok(DataType::Int64)
        }
        "regexp_count" => {
            check_arity(name, args, 2, Some(3))?;
            Ok(DataType::Int64)
        }
        // Bool-returning functions
        "isnan" | "iszero" | "isfinite" => {
            check_arity(name, args, 1, Some(1))?;
            Ok(DataType::Boolean)
        }
        "starts_with" | "ends_with" | "contains" | "array_contains" | "array_has" => {
            check_arity(name, args, 2, Some(2))?;
            Ok(DataType::Boolean)
        }
        "regexp_like" => {
            check_arity(name, args, 2, Some(3))?;
            Ok(DataType::Boolean)
        }
        // List<Utf8>-returning functions
        "string_to_array" => {
            check_arity(name, args, 2, Some(2))?;
            Ok(DataType::List(Arc::new(Field::new(
                "item",
                DataType::Utf8,
                true,
            ))))
        }
        "regexp_match" | "regexp_split_to_array" => {
            check_arity(name, args, 2, Some(3))?;
            Ok(DataType::List(Arc::new(Field::new(
                "item",
                DataType::Utf8,
                true,
            ))))
        }
        // Math
        "abs" => {
            check_arity(name, args, 1, Some(1))?;
            let t = dt(0);
            if matches!(t, DataType::Null) {
                Ok(DataType::Int64)
            } else {
                Ok(t)
            }
        }
        "mod" => {
            check_arity(name, args, 2, Some(2))?;
            Ok(coerce_numeric(&dt(0), &dt(1)).unwrap_or(DataType::Float64))
        }
        "sqrt" | "ceil" | "ceiling" | "floor" | "exp" | "ln" | "log10" | "log2" | "sign"
        | "signum" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "degrees" | "radians"
        | "cbrt" => {
            check_arity(name, args, 1, Some(1))?;
            if matches!(name, "ceil" | "ceiling" | "floor") && matches!(dt(0), DataType::Float32) {
                Ok(DataType::Float32)
            } else {
                Ok(DataType::Float64)
            }
        }
        "round" | "trunc" | "log" => {
            check_arity(name, args, 1, Some(2))?;
            if matches!(name, "round" | "trunc") && matches!(dt(0), DataType::Float32) {
                Ok(DataType::Float32)
            } else {
                Ok(DataType::Float64)
            }
        }
        "power" | "pow" | "atan2" => {
            check_arity(name, args, 2, Some(2))?;
            Ok(DataType::Float64)
        }
        // Conditional / multi-arg polymorphic
        "coalesce" | "greatest" | "least" => {
            check_arity(name, args, 1, None)?;
            let mut acc = DataType::Null;
            for a in args {
                acc = coerce_common(&acc, &a.data_type());
            }
            Ok(acc)
        }
        "ifnull" | "nvl" => {
            check_arity(name, args, 2, Some(2))?;
            Ok(coerce_common(&dt(0), &dt(1)))
        }
        "nullif" => {
            check_arity(name, args, 2, Some(2))?;
            Ok(dt(0))
        }
        "nvl2" => {
            check_arity(name, args, 3, Some(3))?;
            Ok(coerce_common(&dt(1), &dt(2)))
        }
        // Date/time
        "extract" | "date_part" => {
            check_arity(name, args, 2, Some(2))?;
            if let Some(BoundExpr::Lit(Val::Str(p), _)) = args.first()
                && p.eq_ignore_ascii_case("epoch")
            {
                return Ok(DataType::Float64);
            }
            Ok(DataType::Int64)
        }
        "date_trunc" => {
            check_arity(name, args, 2, Some(2))?;
            match dt(1) {
                DataType::Timestamp(u, tz) => Ok(DataType::Timestamp(u, tz)),
                _ => Ok(DataType::Timestamp(TimeUnit::Microsecond, None)),
            }
        }
        "to_date" => {
            check_arity(name, args, 1, Some(2))?;
            Ok(DataType::Date32)
        }
        "make_date" => {
            check_arity(name, args, 3, Some(3))?;
            Ok(DataType::Date32)
        }
        "to_timestamp" | "to_timestamp_micros" => {
            check_arity(name, args, 1, Some(2))?;
            Ok(DataType::Timestamp(TimeUnit::Microsecond, None))
        }
        "to_timestamp_millis" => {
            check_arity(name, args, 1, Some(2))?;
            Ok(DataType::Timestamp(TimeUnit::Millisecond, None))
        }
        "to_timestamp_seconds" => {
            check_arity(name, args, 1, Some(2))?;
            Ok(DataType::Timestamp(TimeUnit::Second, None))
        }
        // Nested / array / struct
        "named_struct" => {
            if !args.len().is_multiple_of(2) {
                return Err(EngineError::Plan(
                    "named_struct requires an even number of arguments (name, value, ...)".into(),
                ));
            }
            let mut fields = Vec::with_capacity(args.len() / 2);
            for pair in args.as_chunks::<2>().0 {
                let k = match &pair[0] {
                    BoundExpr::Lit(Val::Str(s), _) => s.clone(),
                    _ => {
                        return Err(EngineError::Plan(
                            "named_struct field names must be string literals".into(),
                        ));
                    }
                };
                fields.push(Arc::new(Field::new(k, pair[1].data_type(), true)));
            }
            Ok(DataType::Struct(Fields::from(fields)))
        }
        "struct" => {
            let fields: Vec<Arc<Field>> = args
                .iter()
                .enumerate()
                .map(|(i, a)| Arc::new(Field::new(format!("c{i}"), a.data_type(), true)))
                .collect();
            Ok(DataType::Struct(Fields::from(fields)))
        }
        "make_array" => {
            let mut elem = DataType::Null;
            for a in args {
                elem = coerce_common(&elem, &a.data_type());
            }
            if matches!(elem, DataType::Null) {
                elem = DataType::Int64;
            }
            Ok(DataType::List(Arc::new(Field::new("item", elem, true))))
        }
        "range" | "generate_series" => {
            check_arity(name, args, 1, Some(3))?;
            Ok(DataType::List(Arc::new(Field::new(
                "item",
                DataType::Int64,
                true,
            ))))
        }
        "array_repeat" => {
            check_arity(name, args, 2, Some(2))?;
            let elem = if matches!(dt(0), DataType::Null) {
                DataType::Int64
            } else {
                dt(0)
            };
            Ok(DataType::List(Arc::new(Field::new("item", elem, true))))
        }
        "array_element" => {
            check_arity(name, args, 2, Some(2))?;
            match dt(0) {
                DataType::List(f) | DataType::LargeList(f) | DataType::FixedSizeList(f, _) => {
                    Ok(f.data_type().clone())
                }
                _ => Ok(DataType::Null),
            }
        }
        "array_concat" => {
            check_arity(name, args, 1, None)?;
            Ok(dt(0))
        }
        "array_distinct" | "array_sort" => {
            check_arity(name, args, 1, Some(1))?;
            Ok(dt(0))
        }
        "array_slice" => {
            check_arity(name, args, 2, Some(3))?;
            Ok(dt(0))
        }
        "flatten" => {
            check_arity(name, args, 1, Some(1))?;
            match dt(0) {
                DataType::List(f) | DataType::LargeList(f) => match f.data_type() {
                    DataType::List(inner) | DataType::LargeList(inner) => {
                        Ok(DataType::List(Arc::clone(inner)))
                    }
                    _ => Ok(dt(0)),
                },
                _ => Ok(dt(0)),
            }
        }
        "map_keys" => {
            check_arity(name, args, 1, Some(1))?;
            match dt(0) {
                DataType::Map(f, _) => match f.data_type() {
                    DataType::Struct(fs) if !fs.is_empty() => Ok(DataType::List(Arc::new(
                        Field::new("item", fs[0].data_type().clone(), true),
                    ))),
                    _ => Ok(DataType::List(Arc::new(Field::new(
                        "item",
                        DataType::Utf8,
                        true,
                    )))),
                },
                _ => Ok(DataType::List(Arc::new(Field::new(
                    "item",
                    DataType::Utf8,
                    true,
                )))),
            }
        }
        "map_values" => {
            check_arity(name, args, 1, Some(1))?;
            match dt(0) {
                DataType::Map(f, _) => match f.data_type() {
                    DataType::Struct(fs) if fs.len() >= 2 => Ok(DataType::List(Arc::new(
                        Field::new("item", fs[1].data_type().clone(), true),
                    ))),
                    _ => Ok(DataType::List(Arc::new(Field::new(
                        "item",
                        DataType::Utf8,
                        true,
                    )))),
                },
                _ => Ok(DataType::List(Arc::new(Field::new(
                    "item",
                    DataType::Utf8,
                    true,
                )))),
            }
        }
        "map_extract" => {
            check_arity(name, args, 2, Some(2))?;
            match dt(0) {
                DataType::Map(f, _) => match f.data_type() {
                    DataType::Struct(fs) if fs.len() >= 2 => Ok(fs[1].data_type().clone()),
                    _ => Ok(DataType::Null),
                },
                _ => Ok(DataType::Null),
            }
        }
        other => Err(EngineError::Plan(format!("unknown function '{other}'"))),
    }
}

/// Evaluates a scalar function on one row's argument values.
pub fn eval_func(
    name: &str,
    args: &[Val],
    ret_ty: &DataType,
    ctx: &EvalCtx,
) -> Result<Val, EngineError> {
    match name {
        // Null-handling / conditional functions first (do not short-circuit on NULL)
        "coalesce" | "ifnull" | "nvl" => {
            for a in args {
                if !a.is_null() {
                    return cast_val(a, ret_ty, false);
                }
            }
            Ok(Val::Null)
        }
        "nullif" => {
            let a = arg(args, 0, name)?;
            let b = arg(args, 1, name)?;
            if a.is_null() {
                return Ok(Val::Null);
            }
            if !b.is_null() && val_total_eq(a, b) {
                Ok(Val::Null)
            } else {
                Ok(a.clone())
            }
        }
        "nvl2" => {
            let cond = arg(args, 0, name)?;
            let picked = if cond.is_null() {
                arg(args, 2, name)?
            } else {
                arg(args, 1, name)?
            };
            cast_val(picked, ret_ty, false)
        }
        "typeof" => {
            let t = args.first().map(Val::data_type).unwrap_or(DataType::Null);
            Ok(Val::Str(crate::render::type_name(&t)))
        }
        "greatest" => {
            let mut best: Option<Val> = None;
            for a in args {
                if a.is_null() {
                    continue;
                }
                let v = cast_val(a, ret_ty, false)?;
                best = Some(match best {
                    None => v,
                    Some(cur) => {
                        if cmp_non_null(&v, &cur).is_gt() {
                            v
                        } else {
                            cur
                        }
                    }
                });
            }
            Ok(best.unwrap_or(Val::Null))
        }
        "least" => {
            let mut best: Option<Val> = None;
            for a in args {
                if a.is_null() {
                    continue;
                }
                let v = cast_val(a, ret_ty, false)?;
                best = Some(match best {
                    None => v,
                    Some(cur) => {
                        if cmp_non_null(&v, &cur).is_lt() {
                            v
                        } else {
                            cur
                        }
                    }
                });
            }
            Ok(best.unwrap_or(Val::Null))
        }
        "concat" => {
            let mut s = String::new();
            for a in args {
                if !a.is_null() {
                    let piece = val_to_string(a);
                    if s.len().saturating_add(piece.len()) > MAX_TEXT_BYTES {
                        return Err(EngineError::Execution(format!(
                            "concat would build {} bytes, over the {MAX_TEXT_BYTES} this tool allows; use a smaller size",
                            s.len().saturating_add(piece.len())
                        )));
                    }
                    s.push_str(&piece);
                }
            }
            Ok(Val::Str(s))
        }
        "concat_ws" => {
            let sep = arg(args, 0, name)?;
            if sep.is_null() {
                return Ok(Val::Null);
            }
            let sep = val_to_string(sep);
            let mut parts = Vec::new();
            let mut total = 0usize;
            for a in &args[1..] {
                if !a.is_null() {
                    let piece = val_to_string(a);
                    let sep_len = if parts.is_empty() { 0 } else { sep.len() };
                    total = total.saturating_add(sep_len).saturating_add(piece.len());
                    if total > MAX_TEXT_BYTES {
                        return Err(EngineError::Execution(format!(
                            "concat_ws would build {total} bytes, over the {MAX_TEXT_BYTES} this tool allows; use a smaller size"
                        )));
                    }
                    parts.push(piece);
                }
            }
            Ok(Val::Str(parts.join(&sep)))
        }
        "named_struct" => {
            let DataType::Struct(fields) = ret_ty else {
                return Err(EngineError::Execution(
                    "named_struct expects struct type".into(),
                ));
            };
            let mut items = Vec::with_capacity(fields.len());
            for (pair, f) in args.as_chunks::<2>().0.iter().zip(fields.iter()) {
                items.push((f.name().clone(), pair[1].clone()));
            }
            Ok(Val::Struct(items, fields.clone()))
        }
        "struct" => {
            let DataType::Struct(fields) = ret_ty else {
                return Err(EngineError::Execution("struct expects struct type".into()));
            };
            let items = args
                .iter()
                .zip(fields.iter())
                .map(|(v, f)| (f.name().clone(), v.clone()))
                .collect();
            Ok(Val::Struct(items, fields.clone()))
        }
        "make_array" => {
            let elem_dt = match ret_ty {
                DataType::List(f) => f.data_type(),
                _ => &DataType::Int64,
            };
            let arr = vals_to_array(args, elem_dt)?;
            Ok(Val::List(arr))
        }
        "array_repeat" => {
            let elem = arg(args, 0, name)?;
            let count_arg = arg(args, 1, name)?;
            if count_arg.is_null() {
                return Ok(Val::Null);
            }
            let Some(n) = count_arg.as_i128() else {
                return Err(EngineError::Execution(
                    "array_repeat expects an integer count".into(),
                ));
            };
            let elem_dt = match ret_ty {
                DataType::List(f) => f.data_type(),
                _ => &DataType::Int64,
            };
            if n <= 0 {
                return Ok(Val::List(arrow_array::new_empty_array(elem_dt)));
            }
            if n > MAX_LIST_ELEMS as i128 {
                return Err(EngineError::Execution(format!(
                    "array_repeat would build {n} elements, over the {MAX_LIST_ELEMS} this tool allows; use a smaller size"
                )));
            }
            let count = usize::try_from(n).map_err(|_| {
                EngineError::ResourcesExhausted("array_repeat too large to materialize".into())
            })?;
            let arr = scalar_to_array_checked(elem, elem_dt, count, &ctx.pool)?;
            Ok(Val::List(arr))
        }
        "current_date" => Ok(Val::Date32(naive_to_date32(ctx.now_utc.date_naive()))),
        "now" | "current_timestamp" => Ok(Val::Timestamp(
            ctx.now_utc.timestamp_micros(),
            TimeUnit::Microsecond,
            None,
        )),
        "pi" => Ok(Val::F64(std::f64::consts::PI)),
        // Everything else is strict in NULL arguments
        _ => eval_strict_func(name, args, ret_ty, ctx),
    }
}

fn eval_strict_func(
    name: &str,
    args: &[Val],
    ret_ty: &DataType,
    ctx: &EvalCtx,
) -> Result<Val, EngineError> {
    if args.iter().any(Val::is_null) {
        return Ok(Val::Null);
    }
    match name {
        // String functions
        "lower" => Ok(Val::Str(val_to_string(arg(args, 0, name)?).to_lowercase())),
        "upper" => Ok(Val::Str(val_to_string(arg(args, 0, name)?).to_uppercase())),
        "length" | "char_length" | "character_length" => Ok(Val::I64(
            val_to_string(arg(args, 0, name)?).chars().count() as i64,
        )),
        "octet_length" => {
            let v = arg(args, 0, name)?;
            let n = match v {
                Val::Bin(b) => b.len(),
                other => val_to_string(other).len(),
            };
            Ok(Val::I64(n as i64))
        }
        "bit_length" => {
            let v = arg(args, 0, name)?;
            let n = match v {
                Val::Bin(b) => b.len(),
                other => val_to_string(other).len(),
            };
            Ok(Val::I64((n as i64).saturating_mul(8)))
        }
        "substr" | "substring" => {
            let s = val_to_string(arg(args, 0, name)?);
            let start = arg(args, 1, name)?
                .as_i128()
                .ok_or_else(|| EngineError::Execution("substr expects integer start".into()))?;
            let chars: Vec<char> = s.chars().collect();
            let clen = chars.len() as i128;
            // SQL 1-based indexing
            let (idx, take_adj) = if start >= 1 {
                let s0 = (start - 1).min(clen);
                (s0 as usize, 0i128)
            } else {
                // Postgres/DataFusion: start <= 0 shifts the window left by (1 - start)
                (0usize, 1i128 - start)
            };
            let out: String = if let Some(len_arg) = args.get(2) {
                let len = len_arg.as_i128().ok_or_else(|| {
                    EngineError::Execution("substr expects integer length".into())
                })?;
                if len < 0 {
                    return Err(EngineError::Execution(
                        "negative substring length not allowed".into(),
                    ));
                }
                let eff = (len - take_adj).clamp(0, clen) as usize;
                chars.into_iter().skip(idx).take(eff).collect()
            } else {
                chars.into_iter().skip(idx).collect()
            };
            Ok(Val::Str(out))
        }
        "overlay" => {
            let s = val_to_string(arg(args, 0, name)?);
            let repl = val_to_string(arg(args, 1, name)?);
            let pos = arg(args, 2, name)?
                .as_i128()
                .ok_or_else(|| EngineError::Execution("overlay expects integer start".into()))?;
            if pos < 1 {
                return Err(EngineError::Execution(
                    "overlay start position must be positive".into(),
                ));
            }
            let chars: Vec<char> = s.chars().collect();
            let repl_chars_len = repl.chars().count() as i128;
            let count = match args.get(3) {
                Some(v) => {
                    let c = v.as_i128().ok_or_else(|| {
                        EngineError::Execution("overlay expects integer count".into())
                    })?;
                    if c < 0 {
                        return Err(EngineError::Execution(
                            "overlay count must not be negative".into(),
                        ));
                    }
                    c
                }
                None => repl_chars_len,
            };
            let clen = chars.len() as i128;
            let start = (pos - 1).min(clen) as usize;
            let end = (pos - 1).saturating_add(count).min(clen) as usize;
            let mut out = String::new();
            out.extend(&chars[..start]);
            out.push_str(&repl);
            out.extend(&chars[end..]);
            if out.len() > MAX_TEXT_BYTES {
                return Err(EngineError::Execution(format!(
                    "overlay would build {} bytes, over the {MAX_TEXT_BYTES} this tool allows; use a smaller size",
                    out.len()
                )));
            }
            Ok(Val::Str(out))
        }
        "trim" | "btrim" => {
            let s = val_to_string(arg(args, 0, name)?);
            if let Some(pat) = args.get(1) {
                let chars: Vec<char> = val_to_string(pat).chars().collect();
                Ok(Val::Str(s.trim_matches(chars.as_slice()).to_string()))
            } else {
                Ok(Val::Str(s.trim().to_string()))
            }
        }
        "ltrim" => {
            let s = val_to_string(arg(args, 0, name)?);
            if let Some(pat) = args.get(1) {
                let chars: Vec<char> = val_to_string(pat).chars().collect();
                Ok(Val::Str(s.trim_start_matches(chars.as_slice()).to_string()))
            } else {
                Ok(Val::Str(s.trim_start().to_string()))
            }
        }
        "rtrim" => {
            let s = val_to_string(arg(args, 0, name)?);
            if let Some(pat) = args.get(1) {
                let chars: Vec<char> = val_to_string(pat).chars().collect();
                Ok(Val::Str(s.trim_end_matches(chars.as_slice()).to_string()))
            } else {
                Ok(Val::Str(s.trim_end().to_string()))
            }
        }
        "left" => {
            let s = val_to_string(arg(args, 0, name)?);
            let n = arg(args, 1, name)?
                .as_i128()
                .ok_or_else(|| EngineError::Execution("left expects an integer count".into()))?;
            let chars: Vec<char> = s.chars().collect();
            let clen = chars.len() as i128;
            let take = if n >= 0 {
                n.min(clen) as usize
            } else {
                (clen + n).max(0) as usize
            };
            Ok(Val::Str(chars[..take].iter().collect()))
        }
        "right" => {
            let s = val_to_string(arg(args, 0, name)?);
            let n = arg(args, 1, name)?
                .as_i128()
                .ok_or_else(|| EngineError::Execution("right expects an integer count".into()))?;
            let chars: Vec<char> = s.chars().collect();
            let clen = chars.len() as i128;
            let skip = if n >= 0 {
                (clen - n).max(0) as usize
            } else {
                (-n).min(clen) as usize
            };
            Ok(Val::Str(chars[skip..].iter().collect()))
        }
        "replace" => {
            let src = val_to_string(arg(args, 0, name)?);
            let from = val_to_string(arg(args, 1, name)?);
            let to = val_to_string(arg(args, 2, name)?);
            let out = src.replace(&from, &to);
            if out.len() > MAX_TEXT_BYTES {
                return Err(EngineError::Execution(format!(
                    "replace would build {} bytes, over the {MAX_TEXT_BYTES} this tool allows; use a smaller size",
                    out.len()
                )));
            }
            Ok(Val::Str(out))
        }
        "split_part" => {
            let s = val_to_string(arg(args, 0, name)?);
            let delim = val_to_string(arg(args, 1, name)?);
            let n = arg(args, 2, name)?
                .as_i128()
                .ok_or_else(|| EngineError::Execution("split_part expects an integer".into()))?;
            if n == 0 {
                return Err(EngineError::Execution(
                    "split_part field position must not be zero".into(),
                ));
            }
            let parts: Vec<&str> = if delim.is_empty() {
                vec![s.as_str()]
            } else {
                s.split(&delim).collect()
            };
            let plen = parts.len() as i128;
            let idx = if n > 0 {
                if n > plen {
                    return Ok(Val::Str(String::new()));
                }
                (n - 1) as usize
            } else {
                let back = -n;
                if back > plen {
                    return Ok(Val::Str(String::new()));
                }
                (plen - back) as usize
            };
            Ok(Val::Str(parts.get(idx).copied().unwrap_or("").to_string()))
        }
        "strpos" | "instr" | "position" => {
            let haystack = val_to_string(arg(args, 0, name)?);
            let needle = val_to_string(arg(args, 1, name)?);
            let pos = haystack
                .find(&needle)
                .map(|b| haystack[..b].chars().count() as i64 + 1)
                .unwrap_or(0);
            Ok(Val::I64(pos))
        }
        "starts_with" => Ok(Val::Bool(
            val_to_string(arg(args, 0, name)?).starts_with(&val_to_string(arg(args, 1, name)?)),
        )),
        "ends_with" => Ok(Val::Bool(
            val_to_string(arg(args, 0, name)?).ends_with(&val_to_string(arg(args, 1, name)?)),
        )),
        "contains" => Ok(Val::Bool(
            val_to_string(arg(args, 0, name)?).contains(&val_to_string(arg(args, 1, name)?)),
        )),
        "reverse" => Ok(Val::Str(
            val_to_string(arg(args, 0, name)?).chars().rev().collect(),
        )),
        "repeat" => {
            let s = val_to_string(arg(args, 0, name)?);
            let n = arg(args, 1, name)?
                .as_i128()
                .ok_or_else(|| EngineError::Execution("repeat expects an integer count".into()))?;
            if n <= 0 || s.is_empty() {
                return Ok(Val::Str(String::new()));
            }
            let total_bytes = n.saturating_mul(s.len() as i128);
            if total_bytes > MAX_TEXT_BYTES as i128 {
                return Err(EngineError::Execution(format!(
                    "repeat would build {total_bytes} bytes, over the {MAX_TEXT_BYTES} this tool allows; use a smaller size"
                )));
            }
            let count = usize::try_from(n)
                .map_err(|_| EngineError::ResourcesExhausted("memory allocation failed".into()))?;
            let bytes = count.saturating_mul(s.len());
            let _guard = ctx.pool.reserve(bytes)?;
            let mut out = String::new();
            out.try_reserve_exact(bytes)
                .map_err(|_| EngineError::ResourcesExhausted("memory allocation failed".into()))?;
            for _ in 0..count {
                out.push_str(&s);
            }
            Ok(Val::Str(out))
        }
        "lpad" | "rpad" => {
            let s = val_to_string(arg(args, 0, name)?);
            let target_i = arg(args, 1, name)?.as_i128().ok_or_else(|| {
                EngineError::Execution(format!("{name} expects an integer length"))
            })?;
            if target_i <= 0 {
                return Ok(Val::Str(String::new()));
            }
            if target_i > MAX_TEXT_BYTES as i128 {
                return Err(EngineError::Execution(format!(
                    "{name} would build {target_i} characters, over the {MAX_TEXT_BYTES} this tool allows; use a smaller size"
                )));
            }
            let target = usize::try_from(target_i)
                .map_err(|_| EngineError::ResourcesExhausted("memory allocation failed".into()))?;
            let fill = args
                .get(2)
                .map(val_to_string)
                .unwrap_or_else(|| " ".to_string());
            let chars: Vec<char> = s.chars().collect();
            if chars.len() >= target {
                return Ok(Val::Str(chars[..target].iter().collect()));
            }
            if fill.is_empty() {
                return Ok(Val::Str(s));
            }
            let need = target - chars.len();
            let fill_chars: Vec<char> = fill.chars().collect();
            // Compute exact pad byte length before allocating.
            let full_cycles = need / fill_chars.len();
            let rem = need % fill_chars.len();
            let rem_bytes: usize = fill_chars[..rem].iter().map(|c| c.len_utf8()).sum();
            let pad_bytes = full_cycles
                .saturating_mul(fill.len())
                .saturating_add(rem_bytes);
            let total_bytes = pad_bytes.saturating_add(s.len());
            if total_bytes > MAX_TEXT_BYTES {
                return Err(EngineError::Execution(format!(
                    "{name} would build {total_bytes} bytes, over the {MAX_TEXT_BYTES} this tool allows; use a smaller size"
                )));
            }
            let _guard = ctx.pool.reserve(total_bytes)?;
            let mut pad = String::new();
            pad.try_reserve_exact(total_bytes)
                .map_err(|_| EngineError::ResourcesExhausted("memory allocation failed".into()))?;
            if name == "lpad" {
                for _ in 0..full_cycles {
                    pad.push_str(&fill);
                }
                for &c in &fill_chars[..rem] {
                    pad.push(c);
                }
                pad.push_str(&s);
            } else {
                pad.push_str(&s);
                for _ in 0..full_cycles {
                    pad.push_str(&fill);
                }
                for &c in &fill_chars[..rem] {
                    pad.push(c);
                }
            }
            Ok(Val::Str(pad))
        }
        "initcap" => {
            let s = val_to_string(arg(args, 0, name)?);
            let mut out = String::with_capacity(s.len());
            let mut new_word = true;
            for c in s.chars() {
                if c.is_alphanumeric() {
                    if new_word {
                        out.extend(c.to_uppercase());
                        new_word = false;
                    } else {
                        out.extend(c.to_lowercase());
                    }
                } else {
                    out.push(c);
                    new_word = true;
                }
            }
            Ok(Val::Str(out))
        }
        "ascii" => Ok(Val::I64(
            val_to_string(arg(args, 0, name)?)
                .chars()
                .next()
                .map_or(0, |c| c as i64),
        )),
        "chr" => {
            let code = arg(args, 0, name)?.as_i128().ok_or_else(|| {
                EngineError::Execution("chr expects an integer code point".into())
            })?;
            let ch = u32::try_from(code)
                .ok()
                .and_then(char::from_u32)
                .ok_or_else(|| {
                    EngineError::Execution(format!("invalid unicode code point {code}"))
                })?;
            Ok(Val::Str(ch.to_string()))
        }
        "translate" => {
            let src = val_to_string(arg(args, 0, name)?);
            let from: Vec<char> = val_to_string(arg(args, 1, name)?).chars().collect();
            let to: Vec<char> = val_to_string(arg(args, 2, name)?).chars().collect();
            let mut out = String::with_capacity(src.len());
            for c in src.chars() {
                match from.iter().position(|&f| f == c) {
                    Some(i) => {
                        if let Some(&t) = to.get(i) {
                            out.push(t);
                        }
                    }
                    None => out.push(c),
                }
            }
            Ok(Val::Str(out))
        }
        "string_to_array" => {
            let s = val_to_string(arg(args, 0, name)?);
            let delim = val_to_string(arg(args, 1, name)?);
            let parts: Vec<Val> = if delim.is_empty() {
                s.chars().map(|c| Val::Str(c.to_string())).collect()
            } else {
                s.split(&delim).map(|p| Val::Str(p.to_string())).collect()
            };
            Ok(Val::List(vals_to_array(&parts, &DataType::Utf8)?))
        }
        // Regex
        "regexp_like" => {
            let text = val_to_string(arg(args, 0, name)?);
            let pat = val_to_string(arg(args, 1, name)?);
            let flags = args.get(2).map(val_to_string).unwrap_or_default();
            let re = ctx.regex(&pat, &flags)?;
            Ok(Val::Bool(re.is_match(&text)))
        }
        "regexp_replace" => {
            let text = val_to_string(arg(args, 0, name)?);
            let pat = val_to_string(arg(args, 1, name)?);
            let rep = translate_sql_replacement(&val_to_string(arg(args, 2, name)?));
            let flags = args.get(3).map(val_to_string).unwrap_or_default();
            let global = flags.contains('g');
            let re = ctx.regex(&pat, &flags)?;
            let out = if global {
                re.replace_all(&text, rep.as_str()).into_owned()
            } else {
                re.replace(&text, rep.as_str()).into_owned()
            };
            Ok(Val::Str(out))
        }
        "regexp_match" => {
            let text = val_to_string(arg(args, 0, name)?);
            let pat = val_to_string(arg(args, 1, name)?);
            let flags = args.get(2).map(val_to_string).unwrap_or_default();
            let re = ctx.regex(&pat, &flags)?;
            match re.captures(&text) {
                None => Ok(Val::Null),
                Some(caps) => {
                    let vals: Vec<Val> = if caps.len() > 1 {
                        (1..caps.len())
                            .map(|i| match caps.get(i) {
                                Some(m) => Val::Str(m.as_str().to_string()),
                                None => Val::Null,
                            })
                            .collect()
                    } else {
                        vec![Val::Str(caps.get(0).unwrap().as_str().to_string())]
                    };
                    Ok(Val::List(vals_to_array(&vals, &DataType::Utf8)?))
                }
            }
        }
        "regexp_split_to_array" => {
            let text = val_to_string(arg(args, 0, name)?);
            let pat = val_to_string(arg(args, 1, name)?);
            let flags = args.get(2).map(val_to_string).unwrap_or_default();
            let re = ctx.regex(&pat, &flags)?;
            let parts: Vec<Val> = re.split(&text).map(|p| Val::Str(p.to_string())).collect();
            Ok(Val::List(vals_to_array(&parts, &DataType::Utf8)?))
        }
        "regexp_count" => {
            let text = val_to_string(arg(args, 0, name)?);
            let pat = val_to_string(arg(args, 1, name)?);
            let flags = args.get(2).map(val_to_string).unwrap_or_default();
            let re = ctx.regex(&pat, &flags)?;
            Ok(Val::I64(re.find_iter(&text).count() as i64))
        }
        "regexp_substr" => {
            let text = val_to_string(arg(args, 0, name)?);
            let pat = val_to_string(arg(args, 1, name)?);
            let flags = args.get(2).map(val_to_string).unwrap_or_default();
            let re = ctx.regex(&pat, &flags)?;
            Ok(match re.find(&text) {
                Some(m) => Val::Str(m.as_str().to_string()),
                None => Val::Null,
            })
        }
        // Math
        "abs" => match arg(args, 0, name)? {
            Val::I8(v) => v
                .checked_abs()
                .map(Val::I8)
                .ok_or_else(|| EngineError::Execution(format!("abs({v}) overflow"))),
            Val::I16(v) => v
                .checked_abs()
                .map(Val::I16)
                .ok_or_else(|| EngineError::Execution(format!("abs({v}) overflow"))),
            Val::I32(v) => v
                .checked_abs()
                .map(Val::I32)
                .ok_or_else(|| EngineError::Execution(format!("abs({v}) overflow"))),
            Val::I64(v) => v
                .checked_abs()
                .map(Val::I64)
                .ok_or_else(|| EngineError::Execution(format!("abs({v}) overflow"))),
            u @ (Val::U8(_) | Val::U16(_) | Val::U32(_) | Val::U64(_)) => Ok(u.clone()),
            Val::F32(v) => Ok(Val::F32(v.abs())),
            Val::F64(v) => Ok(Val::F64(v.abs())),
            Val::Decimal128(v, p, s) => v
                .checked_abs()
                .map(|x| Val::Decimal128(x, *p, *s))
                .ok_or_else(|| EngineError::Execution("abs overflow".into())),
            _ => Err(EngineError::Execution("abs expects a number".into())),
        },
        "sqrt" => {
            let x = arg(args, 0, name)?
                .as_f64()
                .ok_or_else(|| EngineError::Execution("sqrt expects a number".into()))?;
            if x < 0.0 {
                return Err(EngineError::Execution(format!(
                    "Cannot take square root of a negative number {x}"
                )));
            }
            Ok(Val::F64(x.sqrt()))
        }
        "ceil" | "ceiling" => {
            let x = arg(args, 0, name)?
                .as_f64()
                .ok_or_else(|| EngineError::Execution("ceil expects a number".into()))?;
            Ok(if matches!(ret_ty, DataType::Float32) {
                Val::F32(x.ceil() as f32)
            } else {
                Val::F64(x.ceil())
            })
        }
        "floor" => {
            let x = arg(args, 0, name)?
                .as_f64()
                .ok_or_else(|| EngineError::Execution("floor expects a number".into()))?;
            Ok(if matches!(ret_ty, DataType::Float32) {
                Val::F32(x.floor() as f32)
            } else {
                Val::F64(x.floor())
            })
        }
        "round" => {
            let x = arg(args, 0, name)?
                .as_f64()
                .ok_or_else(|| EngineError::Execution("round expects a number".into()))?;
            let digits = args.get(1).and_then(Val::as_i64).unwrap_or(0);
            let out = round_or_trunc_f64(x, digits, f64::round);
            Ok(if matches!(ret_ty, DataType::Float32) {
                Val::F32(out as f32)
            } else {
                Val::F64(out)
            })
        }
        "trunc" => {
            let x = arg(args, 0, name)?
                .as_f64()
                .ok_or_else(|| EngineError::Execution("trunc expects a number".into()))?;
            let digits = args.get(1).and_then(Val::as_i64).unwrap_or(0);
            let out = round_or_trunc_f64(x, digits, f64::trunc);
            Ok(if matches!(ret_ty, DataType::Float32) {
                Val::F32(out as f32)
            } else {
                Val::F64(out)
            })
        }
        "power" | "pow" => {
            let a = arg(args, 0, name)?
                .as_f64()
                .ok_or_else(|| EngineError::Execution("power expects numbers".into()))?;
            let b = arg(args, 1, name)?
                .as_f64()
                .ok_or_else(|| EngineError::Execution("power expects numbers".into()))?;
            Ok(Val::F64(a.powf(b)))
        }
        "exp" => Ok(Val::F64(num_arg(args, 0, name)?.exp())),
        "ln" => Ok(Val::F64(num_arg(args, 0, name)?.ln())),
        "log10" => Ok(Val::F64(num_arg(args, 0, name)?.log10())),
        "log2" => Ok(Val::F64(num_arg(args, 0, name)?.log2())),
        "log" => {
            if args.len() == 1 {
                Ok(Val::F64(num_arg(args, 0, name)?.log10()))
            } else {
                let base = num_arg(args, 0, name)?;
                let x = num_arg(args, 1, name)?;
                Ok(Val::F64(x.log(base)))
            }
        }
        "mod" => {
            let a0 = arg(args, 0, name)?;
            let a1 = arg(args, 1, name)?;
            if is_integer(&a0.data_type()) && is_integer(&a1.data_type()) && is_integer(ret_ty) {
                let a = a0.as_i128().unwrap();
                let b = a1.as_i128().unwrap();
                if b == 0 {
                    return Err(EngineError::Execution("Divide by zero error".into()));
                }
                let rem = a.checked_rem(b).ok_or_else(|| {
                    EngineError::Execution(format!("Overflow happened on: {a} % {b}"))
                })?;
                cast_val(&Val::Decimal128(rem, 38, 0), ret_ty, false)
            } else {
                let a = a0
                    .as_f64()
                    .ok_or_else(|| EngineError::Execution("mod expects numbers".into()))?;
                let b = a1
                    .as_f64()
                    .ok_or_else(|| EngineError::Execution("mod expects numbers".into()))?;
                if b == 0.0 {
                    return Err(EngineError::Execution("Divide by zero error".into()));
                }
                cast_val(&Val::F64(a % b), ret_ty, false)
            }
        }
        "sign" | "signum" => {
            let x = num_arg(args, 0, name)?;
            Ok(Val::F64(if x > 0.0 {
                1.0
            } else if x < 0.0 {
                -1.0
            } else if x == 0.0 {
                0.0
            } else {
                f64::NAN
            }))
        }
        "sin" => Ok(Val::F64(num_arg(args, 0, name)?.sin())),
        "cos" => Ok(Val::F64(num_arg(args, 0, name)?.cos())),
        "tan" => Ok(Val::F64(num_arg(args, 0, name)?.tan())),
        "asin" => Ok(Val::F64(num_arg(args, 0, name)?.asin())),
        "acos" => Ok(Val::F64(num_arg(args, 0, name)?.acos())),
        "atan" => Ok(Val::F64(num_arg(args, 0, name)?.atan())),
        "atan2" => Ok(Val::F64(
            num_arg(args, 0, name)?.atan2(num_arg(args, 1, name)?),
        )),
        "degrees" => Ok(Val::F64(num_arg(args, 0, name)?.to_degrees())),
        "radians" => Ok(Val::F64(num_arg(args, 0, name)?.to_radians())),
        "cbrt" => Ok(Val::F64(num_arg(args, 0, name)?.cbrt())),
        "isnan" => Ok(Val::Bool(
            arg(args, 0, name)?.as_f64().is_some_and(f64::is_nan),
        )),
        "iszero" => Ok(Val::Bool(
            arg(args, 0, name)?.as_f64().is_some_and(|x| x == 0.0),
        )),
        "isfinite" => Ok(Val::Bool(
            arg(args, 0, name)?.as_f64().is_some_and(f64::is_finite),
        )),
        // Date / Time
        "extract" | "date_part" => {
            eval_date_part(&val_to_string(arg(args, 0, name)?), arg(args, 1, name)?)
        }
        "date_trunc" => eval_date_trunc(
            &val_to_string(arg(args, 0, name)?),
            arg(args, 1, name)?,
            ret_ty,
        ),
        "to_date" => {
            let s = val_to_string(arg(args, 0, name)?);
            if let Some(fmt) = args.get(1) {
                let d = NaiveDate::parse_from_str(s.trim(), &val_to_string(fmt)).map_err(|_| {
                    EngineError::Execution(format!("Cannot parse date '{s}' with format"))
                })?;
                Ok(Val::Date32(naive_to_date32(d)))
            } else {
                parse_date32(&s).map(Val::Date32)
            }
        }
        "make_date" => {
            let y = arg(args, 0, name)?
                .as_i128()
                .and_then(|v| i32::try_from(v).ok())
                .ok_or_else(|| EngineError::Execution("invalid year in make_date".into()))?;
            let m = arg(args, 1, name)?
                .as_i128()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| EngineError::Execution("invalid month in make_date".into()))?;
            let d = arg(args, 2, name)?
                .as_i128()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| EngineError::Execution("invalid day in make_date".into()))?;
            let date = NaiveDate::from_ymd_opt(y, m, d)
                .ok_or_else(|| EngineError::Execution(format!("invalid date {y}-{m}-{d}")))?;
            Ok(Val::Date32(naive_to_date32(date)))
        }
        "to_timestamp" | "to_timestamp_micros" | "to_timestamp_millis" | "to_timestamp_seconds" => {
            let target_unit = match name {
                "to_timestamp_millis" => TimeUnit::Millisecond,
                "to_timestamp_seconds" => TimeUnit::Second,
                _ => TimeUnit::Microsecond,
            };
            let v0 = arg(args, 0, name)?;
            match v0 {
                Val::Str(s) => {
                    if let Some(fmt) = args.get(1) {
                        let dt = NaiveDateTime::parse_from_str(s.trim(), &val_to_string(fmt))
                            .map_err(|_| {
                                EngineError::Execution(format!("Cannot parse timestamp '{s}'"))
                            })?;
                        Ok(Val::Timestamp(
                            try_naive_dt_to_ts(dt, target_unit)?,
                            target_unit,
                            None,
                        ))
                    } else {
                        let (us, _) = parse_timestamp_micros(s)?;
                        let v = match target_unit {
                            TimeUnit::Second => us.div_euclid(1_000_000),
                            TimeUnit::Millisecond => us.div_euclid(1_000),
                            _ => us,
                        };
                        Ok(Val::Timestamp(v, target_unit, None))
                    }
                }
                v if v.as_i128().is_some() => {
                    let n = v.as_i128().unwrap();
                    let raw = if name == "to_timestamp" {
                        // `to_timestamp(numeric)` interprets numeric input as Unix seconds.
                        n.checked_mul(1_000_000)
                            .and_then(|us| i64::try_from(us).ok())
                            .ok_or_else(|| {
                                EngineError::Execution("timestamp out of range".into())
                            })?
                    } else {
                        i64::try_from(n)
                            .map_err(|_| EngineError::Execution("timestamp out of range".into()))?
                    };
                    Ok(Val::Timestamp(raw, target_unit, None))
                }
                v if v.as_f64().is_some() && name == "to_timestamp" => {
                    let secs = v.as_f64().unwrap();
                    let us = (secs * 1_000_000.0).trunc();
                    if !us.is_finite() || us < i64::MIN as f64 || us >= 9223372036854775808.0 {
                        return Err(EngineError::Execution("timestamp out of range".into()));
                    }
                    Ok(Val::Timestamp(us as i64, TimeUnit::Microsecond, None))
                }
                _ => cast_val(v0, &DataType::Timestamp(target_unit, None), false),
            }
        }
        "strftime" | "to_char" => {
            let dt = val_to_naive_dt(arg(args, 0, name)?)?;
            let fmt = val_to_string(arg(args, 1, name)?);
            let items: Vec<Item<'_>> = StrftimeItems::new(&fmt).collect();
            if items.iter().any(|it| matches!(it, Item::Error)) {
                return Err(EngineError::Execution(format!(
                    "invalid strftime format '{fmt}'"
                )));
            }
            let mut out = String::new();
            write!(&mut out, "{}", dt.format_with_items(items.into_iter()))
                .map_err(|_| EngineError::Execution(format!("invalid strftime format '{fmt}'")))?;
            Ok(Val::Str(out))
        }
        // Arrays / Lists / Maps
        "cardinality" | "array_length" => match arg(args, 0, name)? {
            Val::List(a) => Ok(Val::I64(a.len() as i64)),
            _ => Err(EngineError::Execution("cardinality expects a list".into())),
        },
        "array_ndims" => match arg(args, 0, name)? {
            Val::List(a) => {
                let mut dims = 1i64;
                let mut dt = a.data_type();
                while let DataType::List(f)
                | DataType::LargeList(f)
                | DataType::FixedSizeList(f, _) = dt
                {
                    dims += 1;
                    dt = f.data_type();
                }
                Ok(Val::I64(dims))
            }
            _ => Err(EngineError::Execution("array_ndims expects a list".into())),
        },
        "array_element" => {
            let Val::List(a) = arg(args, 0, name)? else {
                return Err(EngineError::Execution(
                    "array_element expects a list".into(),
                ));
            };
            let idx = arg(args, 1, name)?.as_i64().ok_or_else(|| {
                EngineError::Execution("array_element expects an integer index".into())
            })?;
            Ok(list_index_1based(a, idx))
        }
        "range" => eval_range(args, false, ctx),
        "generate_series" => eval_range(args, true, ctx),
        "array_contains" | "array_has" => {
            let Val::List(a) = arg(args, 0, name)? else {
                return Err(EngineError::Execution(
                    "array_contains expects a list".into(),
                ));
            };
            let needle = arg(args, 1, name)?;
            let found = (0..a.len()).any(|i| val_total_eq(&array_get(a.as_ref(), i), needle));
            Ok(Val::Bool(found))
        }
        "array_position" => {
            let Val::List(a) = arg(args, 0, name)? else {
                return Err(EngineError::Execution(
                    "array_position expects a list".into(),
                ));
            };
            let needle = arg(args, 1, name)?;
            for i in 0..a.len() {
                if val_total_eq(&array_get(a.as_ref(), i), needle) {
                    return Ok(Val::I64((i + 1) as i64));
                }
            }
            Ok(Val::Null)
        }
        "array_concat" => {
            let mut parts: Vec<&dyn Array> = Vec::new();
            for a in args {
                if let Val::List(arr) = a {
                    parts.push(arr.as_ref());
                } else {
                    return Err(EngineError::Execution("array_concat expects lists".into()));
                }
            }
            if parts.is_empty() {
                return Ok(Val::Null);
            }
            let out = arrow_select::concat::concat(&parts)?;
            Ok(Val::List(out))
        }
        "array_distinct" => {
            let Val::List(a) = arg(args, 0, name)? else {
                return Err(EngineError::Execution(
                    "array_distinct expects a list".into(),
                ));
            };
            let mut seen = HashSet::with_capacity(a.len());
            let mut out = Vec::with_capacity(a.len());
            for i in 0..a.len() {
                let v = array_get(a.as_ref(), i);
                if seen.insert(KeyVal(v.clone())) {
                    out.push(v);
                }
            }
            Ok(Val::List(vals_to_array(&out, a.data_type())?))
        }
        "array_sort" => {
            let Val::List(a) = arg(args, 0, name)? else {
                return Err(EngineError::Execution("array_sort expects a list".into()));
            };
            let mut out: Vec<Val> = (0..a.len()).map(|i| array_get(a.as_ref(), i)).collect();
            out.sort_by(|x, y| crate::sql::value::cmp_sort(x, y, false, false));
            Ok(Val::List(vals_to_array(&out, a.data_type())?))
        }
        "array_to_string" => {
            let Val::List(a) = arg(args, 0, name)? else {
                return Err(EngineError::Execution(
                    "array_to_string expects a list".into(),
                ));
            };
            let sep = val_to_string(arg(args, 1, name)?);
            let null_str = args.get(2).map(val_to_string);
            let mut parts = Vec::new();
            for i in 0..a.len() {
                let v = array_get(a.as_ref(), i);
                if v.is_null() {
                    if let Some(ref ns) = null_str {
                        parts.push(ns.clone());
                    }
                } else {
                    parts.push(val_to_string(&v));
                }
            }
            Ok(Val::Str(parts.join(&sep)))
        }
        "array_slice" => {
            let Val::List(a) = arg(args, 0, name)? else {
                return Err(EngineError::Execution("array_slice expects a list".into()));
            };
            let start = args.get(1).and_then(Val::as_i64);
            let stop = args.get(2).and_then(Val::as_i64);
            Ok(Val::List(slice_list(a, start, stop)))
        }
        "flatten" => {
            let Val::List(outer) = arg(args, 0, name)? else {
                return Err(EngineError::Execution("flatten expects a list".into()));
            };
            let mut parts: Vec<ArrayRef> = Vec::new();
            for i in 0..outer.len() {
                if !outer.is_null(i)
                    && let Some(la) = outer.as_any().downcast_ref::<ListArray>()
                {
                    parts.push(la.value(i));
                }
            }
            if parts.is_empty() {
                let elem = match ret_ty {
                    DataType::List(f) => f.data_type().clone(),
                    _ => DataType::Int64,
                };
                return Ok(Val::List(arrow_array::new_empty_array(&elem)));
            }
            let refs: Vec<&dyn Array> = parts.iter().map(|p| p.as_ref()).collect();
            Ok(Val::List(arrow_select::concat::concat(&refs)?))
        }
        "map_keys" => {
            let Val::Map(entries, _) = arg(args, 0, name)? else {
                return Err(EngineError::Execution("map_keys expects a map".into()));
            };
            let elem = match ret_ty {
                DataType::List(f) => f.data_type(),
                _ => &DataType::Utf8,
            };
            let keys: Vec<Val> = entries.iter().map(|(k, _)| k.clone()).collect();
            Ok(Val::List(vals_to_array(&keys, elem)?))
        }
        "map_values" => {
            let Val::Map(entries, _) = arg(args, 0, name)? else {
                return Err(EngineError::Execution("map_values expects a map".into()));
            };
            let elem = match ret_ty {
                DataType::List(f) => f.data_type(),
                _ => &DataType::Utf8,
            };
            let vals: Vec<Val> = entries.iter().map(|(_, v)| v.clone()).collect();
            Ok(Val::List(vals_to_array(&vals, elem)?))
        }
        "map_extract" => {
            let Val::Map(entries, _) = arg(args, 0, name)? else {
                return Err(EngineError::Execution("map_extract expects a map".into()));
            };
            let needle = arg(args, 1, name)?;
            for (k, v) in entries {
                if val_total_eq(k, needle) {
                    return Ok(v.clone());
                }
            }
            Ok(Val::Null)
        }
        other => Err(EngineError::Execution(format!(
            "unknown function '{other}'"
        ))),
    }
}

fn num_arg(args: &[Val], i: usize, name: &str) -> Result<f64, EngineError> {
    arg(args, i, name)?
        .as_f64()
        .ok_or_else(|| EngineError::Execution(format!("{name} expects a number")))
}

fn round_or_trunc_f64(x: f64, digits: i64, op: fn(f64) -> f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    if digits == 0 {
        return op(x);
    }
    if digits > 300 {
        return x;
    }
    if digits < -300 {
        return if x.is_sign_negative() { -0.0 } else { 0.0 };
    }
    let factor = 10f64.powi(digits as i32);
    let scaled = x * factor;
    if !scaled.is_finite() {
        return if digits > 0 { x } else { 0.0 };
    }
    op(scaled) / factor
}

/// Translates PostgreSQL-style `\1`..`\9` backreferences (and `\\`) into Rust `regex`
/// `${1}`..`${9}` syntax while preserving existing `$1` style references.
fn translate_sql_replacement(rep: &str) -> String {
    let mut out = String::with_capacity(rep.len());
    let mut chars = rep.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.peek().copied() {
                Some(d @ '1'..='9') => {
                    chars.next();
                    out.push_str("${");
                    out.push(d);
                    out.push('}');
                }
                Some('\\') => {
                    chars.next();
                    out.push('\\');
                }
                _ => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn compile_regex(pat: &str, flags: &str) -> Result<Regex, EngineError> {
    let mut inline = String::new();
    for c in flags.chars() {
        match c {
            'i' | 'm' | 's' | 'x' | 'U' => inline.push(c),
            'g' | 'c' => {}
            other => {
                return Err(EngineError::Execution(format!(
                    "unsupported regular expression flag '{other}'"
                )));
            }
        }
    }
    let full = if inline.is_empty() {
        pat.to_string()
    } else {
        format!("(?{inline}){pat}")
    };
    RegexBuilder::new(&full)
        .size_limit(MAX_REGEX_BYTES)
        .dfa_size_limit(MAX_REGEX_BYTES)
        .build()
        .map_err(|e| EngineError::Execution(format!("invalid regular expression: {e}")))
}

pub fn list_index_1based(arr: &ArrayRef, idx: i64) -> Val {
    let len = arr.len() as i128;
    let i = i128::from(idx);
    let pos = if i > 0 {
        i - 1
    } else if i < 0 {
        len + i
    } else {
        return Val::Null;
    };
    if pos < 0 || pos >= len {
        Val::Null
    } else {
        array_get(arr.as_ref(), pos as usize)
    }
}

pub fn slice_list(arr: &ArrayRef, start: Option<i64>, stop: Option<i64>) -> ArrayRef {
    let len = arr.len() as i128;
    let lo = match start {
        None => 0,
        Some(s) if s > 0 => (i128::from(s) - 1).clamp(0, len),
        Some(s) if s < 0 => (len + i128::from(s)).clamp(0, len),
        Some(_) => 0,
    };
    let hi = match stop {
        None => len,
        Some(e) if e >= 0 => i128::from(e).clamp(0, len),
        Some(e) => (len + i128::from(e) + 1).clamp(0, len),
    };
    if hi <= lo {
        arrow_array::new_empty_array(arr.data_type())
    } else {
        arr.slice(lo as usize, (hi - lo) as usize)
    }
}

fn eval_range(args: &[Val], inclusive: bool, ctx: &EvalCtx) -> Result<Val, EngineError> {
    let fname = if inclusive {
        "generate_series"
    } else {
        "range"
    };
    let (start, stop, step) = match args.len() {
        1 => (
            0i64,
            args[0]
                .as_i64()
                .ok_or_else(|| EngineError::Execution("range expects integers".into()))?,
            1i64,
        ),
        2 => (
            args[0]
                .as_i64()
                .ok_or_else(|| EngineError::Execution("range expects integers".into()))?,
            args[1]
                .as_i64()
                .ok_or_else(|| EngineError::Execution("range expects integers".into()))?,
            1i64,
        ),
        3 => (
            args[0]
                .as_i64()
                .ok_or_else(|| EngineError::Execution("range expects integers".into()))?,
            args[1]
                .as_i64()
                .ok_or_else(|| EngineError::Execution("range expects integers".into()))?,
            args[2]
                .as_i64()
                .ok_or_else(|| EngineError::Execution("range expects integers".into()))?,
        ),
        _ => {
            return Err(EngineError::Execution(
                "range expects 1, 2 or 3 integer arguments".into(),
            ));
        }
    };
    if step == 0 {
        return Err(EngineError::Execution("step cannot be zero".into()));
    }
    let count_u128: u128 = if (step > 0 && start > stop) || (step < 0 && start < stop) {
        0
    } else if start == stop {
        u128::from(inclusive)
    } else {
        let diff = (i128::from(stop) - i128::from(start)).unsigned_abs();
        let st = i128::from(step).unsigned_abs();
        if inclusive {
            diff / st + 1
        } else {
            diff.div_ceil(st)
        }
    };
    if count_u128 > MAX_LIST_ELEMS as u128 {
        return Err(EngineError::Execution(format!(
            "{fname} would build {count_u128} elements, over the {MAX_LIST_ELEMS} this tool allows; use a smaller size"
        )));
    }
    let count = usize::try_from(count_u128)
        .map_err(|_| EngineError::ResourcesExhausted("Range too large to materialize".into()))?;
    let _guard = ctx.pool.reserve(count.saturating_mul(8))?;
    let mut vals: Vec<i64> = Vec::new();
    vals.try_reserve_exact(count)
        .map_err(|_| EngineError::ResourcesExhausted("Range too large to materialize".into()))?;
    let mut cur = start;
    for _ in 0..count {
        vals.push(cur);
        cur = cur.wrapping_add(step);
    }
    Ok(Val::List(Arc::new(Int64Array::from(vals))))
}

fn val_to_naive_dt(v: &Val) -> Result<NaiveDateTime, EngineError> {
    match v {
        Val::Date32(d) => date32_to_naive(*d)
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .ok_or_else(|| EngineError::Execution("invalid date".into())),
        Val::Date64(ms) => ts_to_naive_dt(*ms, TimeUnit::Millisecond)
            .ok_or_else(|| EngineError::Execution("invalid date".into())),
        Val::Timestamp(t, u, _) => {
            ts_to_naive_dt(*t, *u).ok_or_else(|| EngineError::Execution("invalid timestamp".into()))
        }
        Val::Str(s) => {
            let (us, _) = parse_timestamp_micros(s)?;
            ts_to_naive_dt(us, TimeUnit::Microsecond)
                .ok_or_else(|| EngineError::Execution("invalid timestamp".into()))
        }
        _ => Err(EngineError::Execution(
            "expected date or timestamp value".into(),
        )),
    }
}

fn eval_date_part(part: &str, v: &Val) -> Result<Val, EngineError> {
    let dt = val_to_naive_dt(v)?;
    let p = part.trim().to_ascii_lowercase();
    match p.as_str() {
        "year" | "years" => Ok(Val::I64(i64::from(dt.year()))),
        "quarter" | "quarters" => Ok(Val::I64(i64::from((dt.month() - 1) / 3 + 1))),
        "month" | "months" => Ok(Val::I64(i64::from(dt.month()))),
        "week" | "weeks" => Ok(Val::I64(i64::from(dt.iso_week().week()))),
        "day" | "days" => Ok(Val::I64(i64::from(dt.day()))),
        "dow" | "dayofweek" => Ok(Val::I64(i64::from(dt.weekday().num_days_from_sunday()))),
        "isodow" => Ok(Val::I64(i64::from(dt.weekday().number_from_monday()))),
        "doy" | "dayofyear" => Ok(Val::I64(i64::from(dt.ordinal()))),
        "hour" | "hours" => Ok(Val::I64(i64::from(dt.hour()))),
        "minute" | "minutes" => Ok(Val::I64(i64::from(dt.minute()))),
        "second" | "seconds" => Ok(Val::I64(i64::from(dt.second()))),
        "millisecond" | "milliseconds" => Ok(Val::I64(
            i64::from(dt.second()) * 1_000 + i64::from(dt.nanosecond() / 1_000_000),
        )),
        "microsecond" | "microseconds" => Ok(Val::I64(
            i64::from(dt.second()) * 1_000_000 + i64::from(dt.nanosecond() / 1_000),
        )),
        "nanosecond" | "nanoseconds" => Ok(Val::I64(
            i64::from(dt.second()) * 1_000_000_000 + i64::from(dt.nanosecond()),
        )),
        "epoch" => Ok(Val::F64(
            dt.and_utc().timestamp() as f64 + f64::from(dt.nanosecond()) / 1e9,
        )),
        _ => Err(EngineError::Execution(format!(
            "unsupported date_part '{part}'"
        ))),
    }
}

fn eval_date_trunc(gran: &str, v: &Val, ret_ty: &DataType) -> Result<Val, EngineError> {
    let dt = val_to_naive_dt(v)?;
    let trunc = match gran.trim().to_ascii_lowercase().as_str() {
        "year" => NaiveDate::from_ymd_opt(dt.year(), 1, 1)
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .ok_or_else(|| EngineError::Execution("date_trunc out of range".into()))?,
        "quarter" => {
            let m = ((dt.month() - 1) / 3) * 3 + 1;
            NaiveDate::from_ymd_opt(dt.year(), m, 1)
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .ok_or_else(|| EngineError::Execution("date_trunc out of range".into()))?
        }
        "month" => NaiveDate::from_ymd_opt(dt.year(), dt.month(), 1)
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .ok_or_else(|| EngineError::Execution("date_trunc out of range".into()))?,
        "week" => {
            let offset = i64::from(dt.weekday().num_days_from_monday());
            dt.date()
                .checked_sub_signed(chrono::Duration::days(offset))
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .ok_or_else(|| EngineError::Execution("date_trunc out of range".into()))?
        }
        "day" => dt
            .date()
            .and_hms_opt(0, 0, 0)
            .ok_or_else(|| EngineError::Execution("date_trunc out of range".into()))?,
        "hour" => dt
            .date()
            .and_hms_opt(dt.hour(), 0, 0)
            .ok_or_else(|| EngineError::Execution("date_trunc out of range".into()))?,
        "minute" => dt
            .date()
            .and_hms_opt(dt.hour(), dt.minute(), 0)
            .ok_or_else(|| EngineError::Execution("date_trunc out of range".into()))?,
        "second" => dt
            .date()
            .and_hms_opt(dt.hour(), dt.minute(), dt.second())
            .ok_or_else(|| EngineError::Execution("date_trunc out of range".into()))?,
        other => {
            return Err(EngineError::Execution(format!(
                "unsupported date_trunc granularity '{other}'"
            )));
        }
    };
    let (unit, tz) = match ret_ty {
        DataType::Timestamp(u, tz) => (*u, tz.clone()),
        _ => (TimeUnit::Microsecond, None),
    };
    Ok(Val::Timestamp(try_naive_dt_to_ts(trunc, unit)?, unit, tz))
}
