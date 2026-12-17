//! Streaming aggregate accumulators with checked integer `SUM`, `DISTINCT`,
//! `FILTER (WHERE ...)`, `ORDER BY`, and incremental memory-pool accounting.
use std::collections::HashSet;
use std::sync::Arc;

use arrow_array::Int64Array;
use arrow_schema::{DataType, Field};

use crate::engine::EngineError;
use crate::sql::value::{
    KeyVal, Val, check_decimal_precision, cmp_non_null, cmp_sort, is_signed_int, is_unsigned_int,
    val_to_string, vals_to_array,
};
use crate::sql::{AggSpec, SortKey};

/// Returns whether `name` (lowercase) is a recognized aggregate function.
pub fn is_agg_name(name: &str) -> bool {
    matches!(
        name,
        "count"
            | "sum"
            | "avg"
            | "min"
            | "max"
            | "string_agg"
            | "array_agg"
            | "median"
            | "approx_distinct"
            | "bool_and"
            | "every"
            | "bool_or"
            | "first_value"
            | "last_value"
            | "stddev"
            | "stddev_samp"
            | "stddev_pop"
            | "var_samp"
            | "variance"
            | "var_pop"
    )
}

/// Infers the Arrow return type of an aggregate function, validating arity.
pub fn infer_agg_type(name: &str, arg_types: &[DataType]) -> Result<DataType, EngineError> {
    let n = arg_types.len();
    let expect = |min: usize, max: usize| {
        if n < min || n > max {
            let want = if min == max {
                format!("{min}")
            } else {
                format!("{min}..={max}")
            };
            Err(EngineError::Plan(format!(
                "aggregate '{name}' expects {want} argument(s), got {n}"
            )))
        } else {
            Ok(())
        }
    };
    let dt0 = arg_types.first().cloned().unwrap_or(DataType::Null);
    match name {
        "count" => {
            expect(0, 1)?;
            Ok(DataType::Int64)
        }
        "approx_distinct" => {
            expect(1, 1)?;
            Ok(DataType::Int64)
        }
        "sum" => {
            expect(1, 1)?;
            if is_signed_int(&dt0) {
                Ok(DataType::Int64)
            } else if is_unsigned_int(&dt0) {
                Ok(DataType::UInt64)
            } else if matches!(dt0, DataType::Float32) {
                Ok(DataType::Float32)
            } else if matches!(dt0, DataType::Float64) {
                Ok(DataType::Float64)
            } else if let DataType::Decimal128(p, s) = dt0 {
                Ok(DataType::Decimal128(p.saturating_add(10).min(38), s))
            } else if matches!(dt0, DataType::Null) {
                Ok(DataType::Int64)
            } else {
                Err(EngineError::Plan(format!("sum does not accept type {dt0}")))
            }
        }
        "avg" | "stddev" | "stddev_samp" | "stddev_pop" | "var_samp" | "variance" | "var_pop" => {
            expect(1, 1)?;
            Ok(DataType::Float64)
        }
        "min" | "max" | "first_value" | "last_value" => {
            expect(1, 1)?;
            Ok(dt0)
        }
        "median" => {
            expect(1, 1)?;
            if crate::sql::value::is_numeric(&dt0) {
                Ok(DataType::Float64)
            } else {
                Ok(dt0)
            }
        }
        "string_agg" => {
            expect(1, 2)?;
            Ok(DataType::Utf8)
        }
        "array_agg" => {
            expect(1, 1)?;
            let elem = if matches!(dt0, DataType::Null) {
                DataType::Int64
            } else {
                dt0
            };
            Ok(DataType::List(Arc::new(Field::new("item", elem, true))))
        }
        "bool_and" | "every" | "bool_or" => {
            expect(1, 1)?;
            Ok(DataType::Boolean)
        }
        other => Err(EngineError::Plan(format!("unknown aggregate '{other}'"))),
    }
}

enum State {
    Count(i64),
    SumSigned(Option<i128>),
    SumUnsigned(Option<u128>),
    SumFloat(Option<f64>, bool), // (sum, is_f32)
    SumDecimal(Option<i128>, u8, i8),
    Avg(f64, u64),
    Min(Option<Val>),
    Max(Option<Val>),
    StringAgg {
        items: Vec<(Vec<Val>, String, Option<String>)>,
    },
    ArrayAggInt64(Vec<Option<i64>>),
    ArrayAgg {
        items: Vec<(Vec<Val>, Val)>,
        elem_ty: DataType,
    },
    Median(Vec<Val>, DataType),
    BoolAnd(Option<bool>),
    BoolOr(Option<bool>),
    First(Option<(Vec<Val>, Val)>),
    Last(Option<(Vec<Val>, Val)>),
    Stats {
        n: u64,
        mean: f64,
        m2: f64,
        kind: StatKind,
    },
}

#[derive(Clone, Copy)]
enum StatKind {
    StddevSamp,
    StddevPop,
    VarSamp,
    VarPop,
}

/// One group's accumulator for an [`AggSpec`].
pub struct Accumulator {
    state: State,
    distinct: Option<HashSet<Vec<KeyVal>>>,
    order_spec: Vec<(bool, bool)>,
    is_star: bool,
}

impl Accumulator {
    pub fn new(spec: &AggSpec) -> Self {
        let distinct = if spec.distinct || spec.name == "approx_distinct" {
            Some(HashSet::new())
        } else {
            None
        };
        let order_spec: Vec<(bool, bool)> = spec
            .order_by
            .iter()
            .map(|k: &SortKey| (k.desc, k.nulls_first))
            .collect();
        let is_star = spec.name == "count" && spec.args.is_empty();
        let state = match spec.name.as_str() {
            "count" | "approx_distinct" => State::Count(0),
            "sum" => match &spec.return_type {
                DataType::Int64 => State::SumSigned(None),
                DataType::UInt64 => State::SumUnsigned(None),
                DataType::Float32 => State::SumFloat(None, true),
                DataType::Decimal128(p, s) => State::SumDecimal(None, *p, *s),
                _ => State::SumFloat(None, false),
            },
            "avg" => State::Avg(0.0, 0),
            "min" => State::Min(None),
            "max" => State::Max(None),
            "string_agg" => State::StringAgg { items: Vec::new() },
            "array_agg" => {
                let elem_ty = match &spec.return_type {
                    DataType::List(f) => f.data_type().clone(),
                    _ => DataType::Int64,
                };
                if elem_ty == DataType::Int64 && order_spec.is_empty() && distinct.is_none() {
                    State::ArrayAggInt64(Vec::new())
                } else {
                    State::ArrayAgg {
                        items: Vec::new(),
                        elem_ty,
                    }
                }
            }
            "median" => State::Median(Vec::new(), spec.return_type.clone()),
            "bool_and" | "every" => State::BoolAnd(None),
            "bool_or" => State::BoolOr(None),
            "first_value" => State::First(None),
            "last_value" => State::Last(None),
            "stddev" | "stddev_samp" => State::Stats {
                n: 0,
                mean: 0.0,
                m2: 0.0,
                kind: StatKind::StddevSamp,
            },
            "stddev_pop" => State::Stats {
                n: 0,
                mean: 0.0,
                m2: 0.0,
                kind: StatKind::StddevPop,
            },
            "var_samp" | "variance" => State::Stats {
                n: 0,
                mean: 0.0,
                m2: 0.0,
                kind: StatKind::VarSamp,
            },
            "var_pop" => State::Stats {
                n: 0,
                mean: 0.0,
                m2: 0.0,
                kind: StatKind::VarPop,
            },
            _ => State::Count(0),
        };
        Self {
            state,
            distinct,
            order_spec,
            is_star,
        }
    }

    /// Fast path for `count(*)` over a whole unfiltered batch.
    pub fn add_count_star(&mut self, rows: usize) {
        if let State::Count(c) = &mut self.state {
            *c += rows as i64;
        }
    }

    /// Returns whether this accumulator can report its current value in O(1) via [`Self::peek`].
    pub fn supports_incremental_peek(&self) -> bool {
        self.distinct.is_none()
            && self.order_spec.is_empty()
            && matches!(
                self.state,
                State::Count(_)
                    | State::SumSigned(_)
                    | State::SumUnsigned(_)
                    | State::SumFloat(..)
                    | State::SumDecimal(..)
                    | State::Avg(..)
                    | State::Min(_)
                    | State::Max(_)
                    | State::BoolAnd(_)
                    | State::BoolOr(_)
                    | State::Stats { .. }
            )
    }

    /// Reads the current aggregate value without consuming the accumulator (for streaming
    /// running window frames `UNBOUNDED PRECEDING .. CURRENT ROW`).
    pub fn peek(&self) -> Result<Val, EngineError> {
        match &self.state {
            State::Count(c) => Ok(Val::I64(*c)),
            State::SumSigned(None) => Ok(Val::Null),
            State::SumSigned(Some(total)) => match i64::try_from(*total) {
                Ok(n) => Ok(Val::I64(n)),
                Err(_) => Err(EngineError::Execution(format!(
                    "Can't cast value {total} to Int64: out of range Int64"
                ))),
            },
            State::SumUnsigned(None) => Ok(Val::Null),
            State::SumUnsigned(Some(total)) => match u64::try_from(*total) {
                Ok(n) => Ok(Val::U64(n)),
                Err(_) => Err(EngineError::Execution(format!(
                    "Can't cast value {total} to UInt64: out of range UInt64"
                ))),
            },
            State::SumFloat(None, _) => Ok(Val::Null),
            State::SumFloat(Some(f), true) => Ok(Val::F32(*f as f32)),
            State::SumFloat(Some(f), false) => Ok(Val::F64(*f)),
            State::SumDecimal(None, _, _) => Ok(Val::Null),
            State::SumDecimal(Some(d), p, s) => {
                let checked = check_decimal_precision(*d, *p, *s)?;
                Ok(Val::Decimal128(checked, *p, *s))
            }
            State::Avg(_, 0) => Ok(Val::Null),
            State::Avg(sum, cnt) => Ok(Val::F64(*sum / (*cnt as f64))),
            State::Min(v) | State::Max(v) => Ok(v.clone().unwrap_or(Val::Null)),
            State::BoolAnd(v) | State::BoolOr(v) => Ok(v.map_or(Val::Null, Val::Bool)),
            State::Stats { n, m2, kind, .. } => finalize_stats(*n, *m2, *kind),
            _ => Err(EngineError::Execution(
                "incremental peek unsupported for this aggregate".into(),
            )),
        }
    }

    /// Feeds one row's argument values (and optional `ORDER BY` keys).
    /// Returns the approximate incremental heap bytes allocated by this update.
    pub fn update(&mut self, args: &[Val], order_keys: Vec<Val>) -> Result<usize, EngineError> {
        if self.is_star {
            if let State::Count(c) = &mut self.state {
                *c += 1;
            }
            return Ok(0);
        }
        let v = args.first().unwrap_or(&Val::Null);
        let mut added_bytes = 0usize;

        // `array_agg`, `first_value`, and `last_value` preserve NULLs; other aggregates skip NULLs.
        let keeps_null = matches!(
            self.state,
            State::ArrayAgg { .. } | State::ArrayAggInt64(_) | State::First(_) | State::Last(_)
        );
        if v.is_null() && !keeps_null {
            return Ok(0);
        }

        if let Some(ref mut seen) = self.distinct {
            let key: Vec<KeyVal> = args.iter().cloned().map(KeyVal).collect();
            if !seen.insert(key) {
                return Ok(0);
            }
            added_bytes += args.iter().map(Val::approx_bytes).sum::<usize>() + 24;
        }

        match &mut self.state {
            State::Count(c) => *c += 1,
            State::SumSigned(acc) => {
                let n = v
                    .as_i128()
                    .ok_or_else(|| EngineError::Execution("sum expected signed integer".into()))?;
                let next = match *acc {
                    None => n,
                    Some(cur) => cur.checked_add(n).ok_or_else(|| {
                        EngineError::Execution(
                            "Can't cast value to Int64: out of range Int64".into(),
                        )
                    })?,
                };
                *acc = Some(next);
            }
            State::SumUnsigned(acc) => {
                let n = match v.as_i128() {
                    Some(x) if x >= 0 => x as u128,
                    _ => {
                        return Err(EngineError::Execution(
                            "sum expected unsigned integer".into(),
                        ));
                    }
                };
                let next = match *acc {
                    None => n,
                    Some(cur) => cur.checked_add(n).ok_or_else(|| {
                        EngineError::Execution(
                            "Can't cast value to UInt64: out of range UInt64".into(),
                        )
                    })?,
                };
                *acc = Some(next);
            }
            State::SumFloat(acc, _) => {
                let f = v.as_f64().unwrap_or(f64::NAN);
                *acc = Some(match *acc {
                    None => f,
                    Some(cur) => cur + f,
                });
            }
            State::SumDecimal(acc, _, _) => {
                let d = match v {
                    Val::Decimal128(x, _, _) => *x,
                    other => other.as_i128().unwrap_or(0),
                };
                let next = match *acc {
                    None => d,
                    Some(cur) => cur
                        .checked_add(d)
                        .ok_or_else(|| EngineError::Execution("Decimal sum overflow".into()))?,
                };
                *acc = Some(next);
            }
            State::Avg(sum, cnt) => {
                *sum += v.as_f64().unwrap_or(f64::NAN);
                *cnt += 1;
            }
            State::Min(cur) => {
                if cur.as_ref().is_none_or(|c| cmp_non_null(v, c).is_lt()) {
                    *cur = Some(v.clone());
                }
            }
            State::Max(cur) => {
                if cur.as_ref().is_none_or(|c| cmp_non_null(v, c).is_gt()) {
                    *cur = Some(v.clone());
                }
            }
            State::StringAgg { items } => {
                let row_sep = args.get(1).filter(|s| !s.is_null()).map(val_to_string);
                let txt = val_to_string(v);
                added_bytes += txt.len()
                    + row_sep.as_ref().map_or(0, String::len)
                    + std::mem::size_of::<(Vec<Val>, String, Option<String>)>();
                items.push((order_keys, txt, row_sep));
            }
            State::ArrayAggInt64(vec) => {
                added_bytes += std::mem::size_of::<Option<i64>>();
                vec.push(v.as_i64());
            }
            State::ArrayAgg { items, .. } => {
                added_bytes += v.approx_bytes() + 16;
                items.push((order_keys, v.clone()));
            }
            State::Median(vals, _) => {
                added_bytes += v.approx_bytes();
                vals.push(v.clone());
            }
            State::BoolAnd(acc) => {
                let b = v.as_bool().unwrap_or(false);
                *acc = Some(acc.map_or(b, |c| c && b));
            }
            State::BoolOr(acc) => {
                let b = v.as_bool().unwrap_or(false);
                *acc = Some(acc.map_or(b, |c| c || b));
            }
            State::First(acc) => {
                let take = match acc {
                    None => true,
                    Some((cur_k, _)) if !self.order_spec.is_empty() => {
                        cmp_order_keys(&order_keys, cur_k, &self.order_spec).is_lt()
                    }
                    Some(_) => false,
                };
                if take {
                    *acc = Some((order_keys, v.clone()));
                }
            }
            State::Last(acc) => {
                let take = match acc {
                    None => true,
                    Some((cur_k, _)) if !self.order_spec.is_empty() => {
                        !cmp_order_keys(&order_keys, cur_k, &self.order_spec).is_lt()
                    }
                    Some(_) => true,
                };
                if take {
                    *acc = Some((order_keys, v.clone()));
                }
            }
            State::Stats { n, mean, m2, .. } => {
                let x = v.as_f64().unwrap_or(f64::NAN);
                *n += 1;
                let delta = x - *mean;
                *mean += delta / (*n as f64);
                let delta2 = x - *mean;
                *m2 += delta * delta2;
            }
        }
        Ok(added_bytes)
    }

    /// Produces the final aggregate value (checking integer `SUM` range!).
    pub fn finalize(self) -> Result<Val, EngineError> {
        let order_spec = self.order_spec;
        match self.state {
            State::Count(c) => Ok(Val::I64(c)),
            State::SumSigned(None) => Ok(Val::Null),
            State::SumSigned(Some(total)) => match i64::try_from(total) {
                Ok(n) => Ok(Val::I64(n)),
                Err(_) => Err(EngineError::Execution(format!(
                    "Can't cast value {total} to Int64: out of range Int64"
                ))),
            },
            State::SumUnsigned(None) => Ok(Val::Null),
            State::SumUnsigned(Some(total)) => match u64::try_from(total) {
                Ok(n) => Ok(Val::U64(n)),
                Err(_) => Err(EngineError::Execution(format!(
                    "Can't cast value {total} to UInt64: out of range UInt64"
                ))),
            },
            State::SumFloat(None, _) => Ok(Val::Null),
            State::SumFloat(Some(f), true) => Ok(Val::F32(f as f32)),
            State::SumFloat(Some(f), false) => Ok(Val::F64(f)),
            State::SumDecimal(None, _, _) => Ok(Val::Null),
            State::SumDecimal(Some(d), p, s) => {
                let checked = check_decimal_precision(d, p, s)?;
                Ok(Val::Decimal128(checked, p, s))
            }
            State::Avg(_, 0) => Ok(Val::Null),
            State::Avg(sum, cnt) => Ok(Val::F64(sum / (cnt as f64))),
            State::Min(v) | State::Max(v) => Ok(v.unwrap_or(Val::Null)),
            State::First(v) | State::Last(v) => Ok(v.map_or(Val::Null, |(_, x)| x)),
            State::StringAgg { mut items } => {
                if items.is_empty() {
                    return Ok(Val::Null);
                }
                if !order_spec.is_empty() {
                    items.sort_by(|a, b| cmp_order_keys(&a.0, &b.0, &order_spec));
                }
                let mut out = String::new();
                for (i, (_, txt, sep)) in items.iter().enumerate() {
                    if i > 0
                        && let Some(s) = sep
                    {
                        out.push_str(s);
                    }
                    out.push_str(txt);
                }
                Ok(Val::Str(out))
            }
            State::ArrayAggInt64(vec) => {
                if vec.is_empty() {
                    return Ok(Val::Null);
                }
                Ok(Val::List(Arc::new(Int64Array::from(vec))))
            }
            State::ArrayAgg { mut items, elem_ty } => {
                if items.is_empty() {
                    return Ok(Val::Null);
                }
                if !order_spec.is_empty() {
                    items.sort_by(|a, b| cmp_order_keys(&a.0, &b.0, &order_spec));
                }
                let vals: Vec<Val> = items.into_iter().map(|(_, v)| v).collect();
                Ok(Val::List(vals_to_array(&vals, &elem_ty)?))
            }
            State::Median(mut vals, ret_ty) => {
                if vals.is_empty() {
                    return Ok(Val::Null);
                }
                vals.sort_by(cmp_non_null);
                let len = vals.len();
                if matches!(ret_ty, DataType::Float64) {
                    let m = if len % 2 == 1 {
                        vals[len / 2].as_f64().unwrap_or(f64::NAN)
                    } else {
                        let a = vals[len / 2 - 1].as_f64().unwrap_or(f64::NAN);
                        let b = vals[len / 2].as_f64().unwrap_or(f64::NAN);
                        a / 2.0 + b / 2.0
                    };
                    Ok(Val::F64(m))
                } else {
                    Ok(vals[len / 2].clone())
                }
            }
            State::BoolAnd(v) | State::BoolOr(v) => Ok(v.map_or(Val::Null, Val::Bool)),
            State::Stats { n, m2, kind, .. } => finalize_stats(n, m2, kind),
        }
    }
}

fn finalize_stats(n: u64, m2: f64, kind: StatKind) -> Result<Val, EngineError> {
    let res = match kind {
        StatKind::StddevSamp => {
            if n < 2 {
                return Ok(Val::Null);
            }
            (m2 / ((n - 1) as f64)).sqrt()
        }
        StatKind::StddevPop => {
            if n < 1 {
                return Ok(Val::Null);
            }
            (m2 / (n as f64)).sqrt()
        }
        StatKind::VarSamp => {
            if n < 2 {
                return Ok(Val::Null);
            }
            m2 / ((n - 1) as f64)
        }
        StatKind::VarPop => {
            if n < 1 {
                return Ok(Val::Null);
            }
            m2 / (n as f64)
        }
    };
    Ok(Val::F64(res))
}

fn cmp_order_keys(a: &[Val], b: &[Val], spec: &[(bool, bool)]) -> std::cmp::Ordering {
    for ((x, y), &(desc, nf)) in a.iter().zip(b).zip(spec) {
        let o = cmp_sort(x, y, desc, nf);
        if o.is_ne() {
            return o;
        }
    }
    std::cmp::Ordering::Equal
}
