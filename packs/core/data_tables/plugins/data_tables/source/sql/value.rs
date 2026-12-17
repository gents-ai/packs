//! Exact 17-type value model, Arrow conversions, total ordering, hashing,
//! type coercion, and checked casting.
use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use arrow_array::builder::*;
use arrow_array::cast::AsArray;
use arrow_array::types::*;
use arrow_array::*;
use arrow_buffer::{NullBuffer, OffsetBuffer};
use arrow_schema::{DataType, Field, FieldRef, Fields, IntervalUnit, TimeUnit};
use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc};

use crate::engine::EngineError;

const UNIX_EPOCH_DAYS: i32 = 719_163;

/// Month/day/nanosecond interval representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IntervalVal {
    pub months: i32,
    pub days: i32,
    pub nanos: i64,
}

/// Exact scalar value covering all 17 documented types (plus internal Arrow variants).
#[derive(Clone, Debug)]
pub enum Val {
    Null,
    Bool(bool),
    I8(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
    F32(f32),
    F64(f64),
    Decimal128(i128, u8, i8),
    Str(String),
    Bin(Vec<u8>),
    Date32(i32),
    Date64(i64),
    Time32(i32, TimeUnit),
    Time64(i64, TimeUnit),
    Timestamp(i64, TimeUnit, Option<Arc<str>>),
    Duration(i64, TimeUnit),
    Interval(IntervalVal),
    /// Compact Arrow array for lists (so a 20M-element `range` stays 160 MB instead of 640+ MB).
    List(ArrayRef),
    Struct(Vec<(String, Val)>, Fields),
    Map(Vec<(Val, Val)>, FieldRef),
}

/// Columnar evaluation output: either a single broadcast scalar or a per-row Arrow array.
#[derive(Clone, Debug)]
pub enum ColumnVal {
    Scalar(Val, DataType),
    Array(ArrayRef),
}

impl ColumnVal {
    pub fn into_array(self, num_rows: usize) -> Result<ArrayRef, EngineError> {
        match self {
            Self::Array(a) => Ok(a),
            Self::Scalar(v, dt) => scalar_to_array(&v, &dt, num_rows),
        }
    }

    pub fn get(&self, row: usize) -> Val {
        match self {
            Self::Scalar(v, _) => v.clone(),
            Self::Array(a) => array_get(a.as_ref(), row),
        }
    }
}

impl Val {
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::I8(v) => Some(i64::from(*v)),
            Self::I16(v) => Some(i64::from(*v)),
            Self::I32(v) => Some(i64::from(*v)),
            Self::I64(v) => Some(*v),
            Self::U8(v) => Some(i64::from(*v)),
            Self::U16(v) => Some(i64::from(*v)),
            Self::U32(v) => Some(i64::from(*v)),
            Self::U64(v) => i64::try_from(*v).ok(),
            _ => None,
        }
    }

    pub fn as_i128(&self) -> Option<i128> {
        match self {
            Self::I8(v) => Some(i128::from(*v)),
            Self::I16(v) => Some(i128::from(*v)),
            Self::I32(v) => Some(i128::from(*v)),
            Self::I64(v) => Some(i128::from(*v)),
            Self::U8(v) => Some(i128::from(*v)),
            Self::U16(v) => Some(i128::from(*v)),
            Self::U32(v) => Some(i128::from(*v)),
            Self::U64(v) => Some(i128::from(*v)),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::I8(v) => Some(f64::from(*v)),
            Self::I16(v) => Some(f64::from(*v)),
            Self::I32(v) => Some(f64::from(*v)),
            Self::I64(v) => Some(*v as f64),
            Self::U8(v) => Some(f64::from(*v)),
            Self::U16(v) => Some(f64::from(*v)),
            Self::U32(v) => Some(f64::from(*v)),
            Self::U64(v) => Some(*v as f64),
            Self::F32(v) => Some(f64::from(*v)),
            Self::F64(v) => Some(*v),
            Self::Decimal128(v, _, s) => Some(decimal_to_f64(*v, *s)),
            _ => None,
        }
    }

    pub fn data_type(&self) -> DataType {
        match self {
            Self::Null => DataType::Null,
            Self::Bool(_) => DataType::Boolean,
            Self::I8(_) => DataType::Int8,
            Self::I16(_) => DataType::Int16,
            Self::I32(_) => DataType::Int32,
            Self::I64(_) => DataType::Int64,
            Self::U8(_) => DataType::UInt8,
            Self::U16(_) => DataType::UInt16,
            Self::U32(_) => DataType::UInt32,
            Self::U64(_) => DataType::UInt64,
            Self::F32(_) => DataType::Float32,
            Self::F64(_) => DataType::Float64,
            Self::Decimal128(_, p, s) => DataType::Decimal128(*p, *s),
            Self::Str(_) => DataType::Utf8,
            Self::Bin(_) => DataType::Binary,
            Self::Date32(_) => DataType::Date32,
            Self::Date64(_) => DataType::Date64,
            Self::Time32(_, u) => DataType::Time32(*u),
            Self::Time64(_, u) => DataType::Time64(*u),
            Self::Timestamp(_, u, tz) => DataType::Timestamp(*u, tz.clone()),
            Self::Duration(_, u) => DataType::Duration(*u),
            Self::Interval(_) => DataType::Interval(IntervalUnit::MonthDayNano),
            Self::List(a) => {
                DataType::List(Arc::new(Field::new("item", a.data_type().clone(), true)))
            }
            Self::Struct(_, f) => DataType::Struct(f.clone()),
            Self::Map(_, f) => DataType::Map(Arc::clone(f), false),
        }
    }

    /// Rough heap byte estimate for memory-pool accounting.
    pub fn approx_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + match self {
                Self::Str(s) => s.capacity(),
                Self::Bin(b) => b.capacity(),
                Self::List(a) => a
                    .to_data()
                    .get_slice_memory_size()
                    .unwrap_or_else(|_| a.get_array_memory_size()),
                Self::Struct(fs, _) => fs.iter().map(|(k, v)| k.len() + v.approx_bytes()).sum(),
                Self::Map(es, _) => es
                    .iter()
                    .map(|(k, v)| k.approx_bytes() + v.approx_bytes())
                    .sum(),
                _ => 0,
            }
    }

    pub fn display_expr_literal(&self) -> String {
        match self {
            Self::Null => "NULL".into(),
            Self::Bool(b) => format!("Boolean({b})"),
            Self::I8(v) => format!("Int8({v})"),
            Self::I16(v) => format!("Int16({v})"),
            Self::I32(v) => format!("Int32({v})"),
            Self::I64(v) => format!("Int64({v})"),
            Self::U8(v) => format!("UInt8({v})"),
            Self::U16(v) => format!("UInt16({v})"),
            Self::U32(v) => format!("UInt32({v})"),
            Self::U64(v) => format!("UInt64({v})"),
            Self::F32(v) => format!("Float32({v})"),
            Self::F64(v) => format!("Float64({v})"),
            Self::Decimal128(v, _, s) => format!("Decimal128({})", format_decimal(*v, *s)),
            Self::Str(s) => format!("Utf8(\"{s}\")"),
            Self::Date32(d) => format!("Date32(\"{}\")", format_date32(*d)),
            _ => format!("{self:?}"),
        }
    }
}

/// Wrapper for using [`Val`] as a hash key in `GROUP BY`, `DISTINCT`, `JOIN`, `PARTITION BY`.
#[derive(Clone, Debug)]
pub struct KeyVal(pub Val);

impl PartialEq for KeyVal {
    fn eq(&self, other: &Self) -> bool {
        val_total_eq(&self.0, &other.0)
    }
}

impl Eq for KeyVal {}

impl Hash for KeyVal {
    fn hash<H: Hasher>(&self, state: &mut H) {
        val_hash(&self.0, state);
    }
}

/// Estimates memory bytes of a `RecordBatch` using slice-aware column sizes
/// so sliced batches do not charge the full backing buffer repeatedly.
pub fn batch_slice_bytes(b: &RecordBatch) -> usize {
    64usize.saturating_add(
        b.columns()
            .iter()
            .map(|c| {
                c.to_data()
                    .get_slice_memory_size()
                    .unwrap_or_else(|_| c.get_array_memory_size())
            })
            .sum::<usize>(),
    )
}

/// Returns whether element `i` of `a` is logically null (handling `NullArray`
/// and `DictionaryArray` whose dictionary values may themselves be null).
pub fn array_is_null(a: &dyn Array, i: usize) -> bool {
    if matches!(a.data_type(), DataType::Null) || a.is_null(i) {
        return true;
    }
    if matches!(a.data_type(), DataType::Dictionary(..)) {
        return dictionary_key_index(a, i)
            .map(|k| array_is_null(a.as_any_dictionary().values().as_ref(), k))
            .unwrap_or(true);
    }
    false
}

/// Returns a per-row logical-null vector for `a` (`true` = null).
pub fn array_null_mask(a: &dyn Array) -> Vec<bool> {
    let n = a.len();
    if matches!(a.data_type(), DataType::Null) {
        return vec![true; n];
    }
    match a.logical_nulls() {
        Some(nulls) => (0..n).map(|i| nulls.is_null(i)).collect(),
        None => vec![false; n],
    }
}

fn norm_f64_bits(v: f64) -> u64 {
    if v.is_nan() {
        f64::NAN.to_bits()
    } else if v == 0.0 {
        0.0f64.to_bits()
    } else {
        v.to_bits()
    }
}

/// Extracts an exact `i128` value if `v` is any numeric type representing an
/// exact whole number in `i128` range. Ensures `1`, `1.0`, and `1.00` hash
/// identically.
fn exact_numeric_i128(v: &Val) -> Option<i128> {
    const TWO_POW_127: f64 = 170_141_183_460_469_231_731_687_303_715_884_105_728.0;
    match v {
        Val::I8(n) => Some(i128::from(*n)),
        Val::I16(n) => Some(i128::from(*n)),
        Val::I32(n) => Some(i128::from(*n)),
        Val::I64(n) => Some(i128::from(*n)),
        Val::U8(n) => Some(i128::from(*n)),
        Val::U16(n) => Some(i128::from(*n)),
        Val::U32(n) => Some(i128::from(*n)),
        Val::U64(n) => Some(i128::from(*n)),
        Val::Decimal128(d, _, s) => {
            if *s == 0 {
                Some(*d)
            } else if *s > 0 {
                let p10 = decimal_pow10(*s as u32)?;
                (*d % p10 == 0).then_some(*d / p10)
            } else {
                let p10 = decimal_pow10(s.unsigned_abs() as u32)?;
                d.checked_mul(p10)
            }
        }
        Val::F32(f) => exact_f64_i128(f64::from(*f), TWO_POW_127),
        Val::F64(f) => exact_f64_i128(*f, TWO_POW_127),
        _ => None,
    }
}

fn exact_f64_i128(f: f64, two_pow_127: f64) -> Option<i128> {
    if f.is_finite() && f.fract() == 0.0 && (-two_pow_127..two_pow_127).contains(&f) {
        Some(f as i128)
    } else {
        None
    }
}

fn cmp_i128_f64(n: i128, f: f64) -> Ordering {
    const TWO_POW_127: f64 = 170_141_183_460_469_231_731_687_303_715_884_105_728.0;
    if f.is_nan() {
        return Ordering::Less;
    }
    if f.is_infinite() {
        return if f.is_sign_positive() {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
    if f >= TWO_POW_127 {
        return Ordering::Less;
    }
    if f < -TWO_POW_127 {
        return Ordering::Greater;
    }
    let trunc = f.trunc() as i128;
    match n.cmp(&trunc) {
        Ordering::Equal => {
            let frac = f.fract();
            if frac > 0.0 {
                Ordering::Less
            } else if frac < 0.0 {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        }
        other => other,
    }
}

pub fn val_hash<H: Hasher>(v: &Val, state: &mut H) {
    if let Some(n) = exact_numeric_i128(v) {
        2u8.hash(state);
        n.hash(state);
        return;
    }
    match v {
        Val::Null => 0u8.hash(state),
        Val::Bool(b) => {
            1u8.hash(state);
            b.hash(state);
        }
        Val::F32(f) => {
            3u8.hash(state);
            norm_f64_bits(f64::from(*f)).hash(state);
        }
        Val::F64(f) => {
            3u8.hash(state);
            norm_f64_bits(*f).hash(state);
        }
        Val::Decimal128(n, _, s) => {
            3u8.hash(state);
            norm_f64_bits(decimal_to_f64(*n, *s)).hash(state);
        }
        Val::Str(s) => {
            5u8.hash(state);
            s.hash(state);
        }
        Val::Bin(b) => {
            6u8.hash(state);
            b.hash(state);
        }
        Val::Date32(d) => {
            7u8.hash(state);
            (i64::from(*d) * 86_400_000).hash(state);
        }
        Val::Date64(d) => {
            7u8.hash(state);
            d.hash(state);
        }
        Val::Time32(t, u) => {
            8u8.hash(state);
            time_to_nanos(i64::from(*t), *u).hash(state);
        }
        Val::Time64(t, u) => {
            8u8.hash(state);
            time_to_nanos(*t, *u).hash(state);
        }
        Val::Timestamp(t, u, _) => {
            9u8.hash(state);
            ts_to_nanos_i128(*t, *u).hash(state);
        }
        Val::Duration(d, u) => {
            10u8.hash(state);
            ts_to_nanos_i128(*d, *u).hash(state);
        }
        Val::Interval(iv) => {
            11u8.hash(state);
            iv.hash(state);
        }
        Val::List(a) => {
            12u8.hash(state);
            a.len().hash(state);
            for i in 0..a.len() {
                val_hash(&array_get(a.as_ref(), i), state);
            }
        }
        Val::Struct(fs, _) => {
            13u8.hash(state);
            fs.len().hash(state);
            for (k, v) in fs {
                k.hash(state);
                val_hash(v, state);
            }
        }
        Val::Map(es, _) => {
            14u8.hash(state);
            es.len().hash(state);
            for (k, v) in es {
                val_hash(k, state);
                val_hash(v, state);
            }
        }
        Val::I8(_)
        | Val::I16(_)
        | Val::I32(_)
        | Val::I64(_)
        | Val::U8(_)
        | Val::U16(_)
        | Val::U32(_)
        | Val::U64(_) => unreachable!("handled by exact_numeric_i128"),
    }
}

pub fn val_total_eq(a: &Val, b: &Val) -> bool {
    match (a, b) {
        (Val::Null, Val::Null) => true,
        (Val::Null, _) | (_, Val::Null) => false,
        (Val::List(x), Val::List(y)) => {
            if x.len() != y.len() {
                return false;
            }
            (0..x.len()).all(|i| val_total_eq(&array_get(x.as_ref(), i), &array_get(y.as_ref(), i)))
        }
        (Val::Struct(x, _), Val::Struct(y, _)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|((kx, vx), (ky, vy))| kx == ky && val_total_eq(vx, vy))
        }
        (Val::Map(x, _), Val::Map(y, _)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|((kx, vx), (ky, vy))| val_total_eq(kx, ky) && val_total_eq(vx, vy))
        }
        (Val::Interval(x), Val::Interval(y)) => x == y,
        _ => cmp_non_null(a, b) == Ordering::Equal,
    }
}

fn float_total_cmp(a: f64, b: f64) -> Ordering {
    let a = if a == 0.0 { 0.0 } else { a };
    let b = if b == 0.0 { 0.0 } else { b };
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => a.total_cmp(&b),
    }
}

fn f32_total_cmp(a: f32, b: f32) -> Ordering {
    let a = if a == 0.0 { 0.0 } else { a };
    let b = if b == 0.0 { 0.0 } else { b };
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => a.total_cmp(&b),
    }
}

fn val_type_rank(v: &Val) -> u8 {
    match v {
        Val::Null => 0,
        Val::Bool(_) => 1,
        Val::I8(_)
        | Val::I16(_)
        | Val::I32(_)
        | Val::I64(_)
        | Val::U8(_)
        | Val::U16(_)
        | Val::U32(_)
        | Val::U64(_)
        | Val::F32(_)
        | Val::F64(_)
        | Val::Decimal128(..) => 2,
        Val::Str(_) => 3,
        Val::Bin(_) => 4,
        Val::Date32(_) | Val::Date64(_) => 5,
        Val::Time32(..) | Val::Time64(..) => 6,
        Val::Timestamp(..) => 7,
        Val::Duration(..) => 8,
        Val::Interval(_) => 9,
        Val::List(_) => 10,
        Val::Struct(..) => 11,
        Val::Map(..) => 12,
    }
}

/// Compares two non-null values in total order.
pub fn cmp_non_null(a: &Val, b: &Val) -> Ordering {
    match (a, b) {
        (Val::Bool(x), Val::Bool(y)) => x.cmp(y),
        (Val::F32(x), Val::F32(y)) => f32_total_cmp(*x, *y),
        (Val::F64(x), Val::F64(y)) => float_total_cmp(*x, *y),
        (Val::Decimal128(x, _, sx), Val::Decimal128(y, _, sy)) => cmp_decimals(*x, *sx, *y, *sy),
        (Val::Str(x), Val::Str(y)) => x.as_bytes().cmp(y.as_bytes()),
        (Val::Bin(x), Val::Bin(y)) => x.cmp(y),
        (Val::Date32(x), Val::Date32(y)) => x.cmp(y),
        (Val::Date64(x), Val::Date64(y)) => x.cmp(y),
        (Val::Date32(x), Val::Date64(y)) => (i64::from(*x) * 86_400_000).cmp(y),
        (Val::Date64(x), Val::Date32(y)) => x.cmp(&(i64::from(*y) * 86_400_000)),
        (Val::Time32(x, ux), Val::Time32(y, uy)) => {
            time_to_nanos(i64::from(*x), *ux).cmp(&time_to_nanos(i64::from(*y), *uy))
        }
        (Val::Time64(x, ux), Val::Time64(y, uy)) => {
            time_to_nanos(*x, *ux).cmp(&time_to_nanos(*y, *uy))
        }
        (Val::Time32(x, ux), Val::Time64(y, uy)) => {
            time_to_nanos(i64::from(*x), *ux).cmp(&time_to_nanos(*y, *uy))
        }
        (Val::Time64(x, ux), Val::Time32(y, uy)) => {
            time_to_nanos(*x, *ux).cmp(&time_to_nanos(i64::from(*y), *uy))
        }
        (Val::Timestamp(x, ux, _), Val::Timestamp(y, uy, _)) => {
            ts_to_nanos_i128(*x, *ux).cmp(&ts_to_nanos_i128(*y, *uy))
        }
        (Val::Duration(x, ux), Val::Duration(y, uy)) => {
            ts_to_nanos_i128(*x, *ux).cmp(&ts_to_nanos_i128(*y, *uy))
        }
        (Val::Interval(x), Val::Interval(y)) => {
            (x.months, x.days, x.nanos).cmp(&(y.months, y.days, y.nanos))
        }
        (Val::List(x), Val::List(y)) => {
            let n = x.len().min(y.len());
            for i in 0..n {
                let ord = cmp_sort(
                    &array_get(x.as_ref(), i),
                    &array_get(y.as_ref(), i),
                    false,
                    false,
                );
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            x.len().cmp(&y.len())
        }
        (Val::Struct(x, _), Val::Struct(y, _)) => {
            let n = x.len().min(y.len());
            for i in 0..n {
                let ord = x[i]
                    .0
                    .cmp(&y[i].0)
                    .then_with(|| cmp_sort(&x[i].1, &y[i].1, false, false));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            x.len().cmp(&y.len())
        }
        (Val::Map(x, _), Val::Map(y, _)) => {
            let n = x.len().min(y.len());
            for i in 0..n {
                let ord = cmp_sort(&x[i].0, &y[i].0, false, false)
                    .then_with(|| cmp_sort(&x[i].1, &y[i].1, false, false));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            x.len().cmp(&y.len())
        }
        _ => {
            if let (Some(x), Some(y)) = (exact_numeric_i128(a), exact_numeric_i128(b)) {
                return x.cmp(&y);
            }
            if let (Some(n), Val::F32(f)) = (exact_numeric_i128(a), b) {
                return cmp_i128_f64(n, f64::from(*f));
            }
            if let (Val::F32(f), Some(n)) = (a, exact_numeric_i128(b)) {
                return cmp_i128_f64(n, f64::from(*f)).reverse();
            }
            if let (Some(n), Val::F64(f)) = (exact_numeric_i128(a), b) {
                return cmp_i128_f64(n, *f);
            }
            if let (Val::F64(f), Some(n)) = (a, exact_numeric_i128(b)) {
                return cmp_i128_f64(n, *f).reverse();
            }
            if let (Val::Decimal128(d, _, s), Some(i)) = (a, b.as_i128()) {
                return cmp_decimals(*d, *s, i, 0);
            }
            if let (Some(i), Val::Decimal128(d, _, s)) = (a.as_i128(), b) {
                return cmp_decimals(i, 0, *d, *s);
            }
            if let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) {
                return float_total_cmp(x, y);
            }
            val_type_rank(a).cmp(&val_type_rank(b))
        }
    }
}

/// Compares two values for SQL `ORDER BY` with explicit direction and NULL placement.
pub fn cmp_sort(a: &Val, b: &Val, desc: bool, nulls_first: bool) -> Ordering {
    match (a.is_null(), b.is_null()) {
        (true, true) => Ordering::Equal,
        (true, false) => {
            if nulls_first {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (false, true) => {
            if nulls_first {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (false, false) => {
            let o = cmp_non_null(a, b);
            if desc { o.reverse() } else { o }
        }
    }
}

/// SQL 3-valued comparison (`None` when either operand is NULL).
pub fn cmp_sql(a: &Val, b: &Val) -> Option<Ordering> {
    if a.is_null() || b.is_null() {
        return None;
    }
    // Note: in SQL, NaN comparisons: follow total order like DataFusion/PostgreSQL.
    Some(cmp_non_null(a, b))
}

fn cmp_decimals(a: i128, sa: i8, b: i128, sb: i8) -> Ordering {
    if sa == sb {
        return a.cmp(&b);
    }
    let diff = u32::from(sa.abs_diff(sb));
    if sa < sb {
        match decimal_pow10(diff).and_then(|p| a.checked_mul(p)) {
            Some(scaled) => scaled.cmp(&b),
            None => {
                if a >= 0 {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
        }
    } else {
        match decimal_pow10(diff).and_then(|p| b.checked_mul(p)) {
            Some(scaled) => a.cmp(&scaled),
            None => {
                if b >= 0 {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
        }
    }
}

pub fn decimal_pow10(n: u32) -> Option<i128> {
    10i128.checked_pow(n)
}

pub fn max_decimal_for_precision(p: u8) -> i128 {
    if p >= 38 {
        99_999_999_999_999_999_999_999_999_999_999_999_999_i128
    } else {
        10i128.pow(u32::from(p)) - 1
    }
}

pub fn check_decimal_precision(v: i128, p: u8, s: i8) -> Result<i128, EngineError> {
    let max = max_decimal_for_precision(p) as u128;
    if v.unsigned_abs() > max {
        return Err(EngineError::Execution(format!(
            "Overflow happened on Decimal128({p}, {s}): value out of range"
        )));
    }
    Ok(v)
}

pub fn decimal_to_f64(v: i128, scale: i8) -> f64 {
    if scale >= 0 {
        (v as f64) / 10f64.powi(i32::from(scale))
    } else {
        (v as f64) * 10f64.powi(i32::from(scale.unsigned_abs()))
    }
}

pub fn format_decimal(v: i128, scale: i8) -> String {
    if scale <= 0 {
        if scale == 0 || v == 0 {
            return v.to_string();
        }
        let zeros = "0".repeat(usize::from(scale.unsigned_abs()));
        return format!("{v}{zeros}");
    }
    let neg = v < 0;
    let digits = v.unsigned_abs().to_string();
    let sc = scale as usize;
    let body = if digits.len() <= sc {
        format!("0.{}{digits}", "0".repeat(sc - digits.len()))
    } else {
        let split = digits.len() - sc;
        format!("{}.{}", &digits[..split], &digits[split..])
    };
    if neg { format!("-{body}") } else { body }
}

fn div_round_half_away(v: i128, div: i128) -> i128 {
    let q = v / div;
    let r = v % div;
    if r.unsigned_abs().saturating_mul(2) >= div.unsigned_abs() {
        if v >= 0 { q + 1 } else { q - 1 }
    } else {
        q
    }
}

pub fn parse_decimal(s: &str, p: u8, scale: i8) -> Result<i128, EngineError> {
    let s = s.trim();
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((a, b)) => (a, b),
        None => (rest, ""),
    };
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(EngineError::Execution(format!(
            "Cannot cast string '{s}' to Decimal128({p}, {scale})"
        )));
    }
    let mut val: i128 = if int_part.is_empty() {
        0
    } else {
        int_part.parse::<i128>().map_err(|_| {
            EngineError::Execution(format!(
                "Can't cast value '{s}' to Decimal128({p}, {scale}): out of range"
            ))
        })?
    };
    if scale >= 0 {
        let sc = scale as usize;
        let frac_bytes = frac_part.as_bytes();
        for i in 0..sc {
            let d = if i < frac_bytes.len() {
                i128::from(frac_bytes[i] - b'0')
            } else {
                0
            };
            val = val
                .checked_mul(10)
                .and_then(|x| x.checked_add(d))
                .ok_or_else(|| {
                    EngineError::Execution(format!(
                        "Can't cast value '{s}' to Decimal128({p}, {scale}): out of range"
                    ))
                })?;
        }
        // Round half away from zero if extra fractional digits exist
        if frac_bytes.len() > sc && frac_bytes[sc] >= b'5' {
            val = val.checked_add(1).ok_or_else(|| {
                EngineError::Execution(format!(
                    "Can't cast value '{s}' to Decimal128({p}, {scale}): out of range"
                ))
            })?;
        }
    } else {
        let shift = u32::from(scale.unsigned_abs());
        val = match decimal_pow10(shift) {
            Some(div) => div_round_half_away(val, div),
            None => 0,
        };
    }
    if neg {
        val = val.checked_neg().ok_or_else(|| {
            EngineError::Execution(format!(
                "Can't cast value '{s}' to Decimal128({p}, {scale}): out of range"
            ))
        })?;
    }
    check_decimal_precision(val, p, scale)
}

pub fn time_to_nanos(v: i64, u: TimeUnit) -> i64 {
    match u {
        TimeUnit::Second => v.saturating_mul(1_000_000_000),
        TimeUnit::Millisecond => v.saturating_mul(1_000_000),
        TimeUnit::Microsecond => v.saturating_mul(1_000),
        TimeUnit::Nanosecond => v,
    }
}

pub fn ts_to_nanos_i128(v: i64, u: TimeUnit) -> i128 {
    match u {
        TimeUnit::Second => i128::from(v) * 1_000_000_000,
        TimeUnit::Millisecond => i128::from(v) * 1_000_000,
        TimeUnit::Microsecond => i128::from(v) * 1_000,
        TimeUnit::Nanosecond => i128::from(v),
    }
}

pub fn date32_to_naive(days: i32) -> Option<NaiveDate> {
    NaiveDate::from_num_days_from_ce_opt(UNIX_EPOCH_DAYS.checked_add(days)?)
}

pub fn naive_to_date32(d: NaiveDate) -> i32 {
    d.num_days_from_ce() - UNIX_EPOCH_DAYS
}

pub fn format_date32(days: i32) -> String {
    date32_to_naive(days)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| days.to_string())
}

pub fn ts_to_naive_dt(v: i64, unit: TimeUnit) -> Option<NaiveDateTime> {
    let (secs, nanos) = match unit {
        TimeUnit::Second => (v, 0u32),
        TimeUnit::Millisecond => (
            v.div_euclid(1_000),
            (v.rem_euclid(1_000) * 1_000_000) as u32,
        ),
        TimeUnit::Microsecond => (
            v.div_euclid(1_000_000),
            (v.rem_euclid(1_000_000) * 1_000) as u32,
        ),
        TimeUnit::Nanosecond => (
            v.div_euclid(1_000_000_000),
            v.rem_euclid(1_000_000_000) as u32,
        ),
    };
    Utc.timestamp_opt(secs, nanos)
        .single()
        .map(|dt| dt.naive_utc())
}

pub fn try_naive_dt_to_ts(dt: NaiveDateTime, unit: TimeUnit) -> Result<i64, EngineError> {
    let secs = dt.and_utc().timestamp();
    let nanos = i64::from(dt.nanosecond());
    let res = match unit {
        TimeUnit::Second => Some(secs),
        TimeUnit::Millisecond => secs
            .checked_mul(1_000)
            .and_then(|s| s.checked_add(nanos / 1_000_000)),
        TimeUnit::Microsecond => secs
            .checked_mul(1_000_000)
            .and_then(|s| s.checked_add(nanos / 1_000)),
        TimeUnit::Nanosecond => secs
            .checked_mul(1_000_000_000)
            .and_then(|s| s.checked_add(nanos)),
    };
    res.ok_or_else(|| EngineError::Execution("timestamp out of range".into()))
}

pub fn naive_dt_to_ts(dt: NaiveDateTime, unit: TimeUnit) -> i64 {
    try_naive_dt_to_ts(dt, unit).unwrap_or(i64::MAX)
}

pub fn parse_date32(s: &str) -> Result<i32, EngineError> {
    let s = s.trim();
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Ok(naive_to_date32(d));
    }
    if let Ok((us, _)) = parse_timestamp_micros(s)
        && let Some(dt) = ts_to_naive_dt(us, TimeUnit::Microsecond)
    {
        return Ok(naive_to_date32(dt.date()));
    }
    Err(EngineError::Execution(format!(
        "Cannot cast string '{s}' to Date32"
    )))
}

pub fn parse_timestamp_micros(s: &str) -> Result<(i64, bool), EngineError> {
    let s = s.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Ok((dt.timestamp_micros(), true));
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f%:z",
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%d %H:%M:%S%.fZ",
        "%Y-%m-%dT%H:%M:%S%.fZ",
    ] {
        if let Ok(dt) = chrono::DateTime::parse_from_str(s, fmt) {
            return Ok((dt.timestamp_micros(), true));
        }
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Ok((naive_dt_to_ts(dt, TimeUnit::Microsecond), false));
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        let dt = d.and_hms_opt(0, 0, 0).unwrap();
        return Ok((naive_dt_to_ts(dt, TimeUnit::Microsecond), false));
    }
    Err(EngineError::Execution(format!(
        "Cannot cast string '{s}' to Timestamp"
    )))
}

pub fn parse_time64_nanos(s: &str) -> Result<i64, EngineError> {
    let s = s.trim();
    for fmt in ["%H:%M:%S%.f", "%H:%M"] {
        if let Ok(t) = NaiveTime::parse_from_str(s, fmt) {
            let nanos = i64::from(t.num_seconds_from_midnight()) * 1_000_000_000
                + i64::from(t.nanosecond());
            return Ok(nanos);
        }
    }
    Err(EngineError::Execution(format!(
        "Cannot cast string '{s}' to Time"
    )))
}

/// Reads row `i` from any Arrow array into a [`Val`].
pub fn array_get(a: &dyn Array, i: usize) -> Val {
    if a.is_null(i) {
        return Val::Null;
    }
    match a.data_type() {
        DataType::Null => Val::Null,
        DataType::Boolean => Val::Bool(a.as_boolean().value(i)),
        DataType::Int8 => Val::I8(a.as_primitive::<Int8Type>().value(i)),
        DataType::Int16 => Val::I16(a.as_primitive::<Int16Type>().value(i)),
        DataType::Int32 => Val::I32(a.as_primitive::<Int32Type>().value(i)),
        DataType::Int64 => Val::I64(a.as_primitive::<Int64Type>().value(i)),
        DataType::UInt8 => Val::U8(a.as_primitive::<UInt8Type>().value(i)),
        DataType::UInt16 => Val::U16(a.as_primitive::<UInt16Type>().value(i)),
        DataType::UInt32 => Val::U32(a.as_primitive::<UInt32Type>().value(i)),
        DataType::UInt64 => Val::U64(a.as_primitive::<UInt64Type>().value(i)),
        DataType::Float16 => Val::F32(a.as_primitive::<Float16Type>().value(i).to_f32()),
        DataType::Float32 => Val::F32(a.as_primitive::<Float32Type>().value(i)),
        DataType::Float64 => Val::F64(a.as_primitive::<Float64Type>().value(i)),
        DataType::Decimal128(p, s) => {
            Val::Decimal128(a.as_primitive::<Decimal128Type>().value(i), *p, *s)
        }
        DataType::Decimal256(p, s) => {
            let v = a.as_primitive::<Decimal256Type>().value(i);
            let p128 = (*p).min(38);
            if let Some(n) = v.to_i128()
                && check_decimal_precision(n, p128, *s).is_ok()
            {
                Val::Decimal128(n, p128, *s)
            } else {
                let raw = v.to_string().parse::<f64>().unwrap_or(f64::NAN);
                let scaled = if *s >= 0 {
                    raw / 10f64.powi(i32::from(*s))
                } else {
                    raw * 10f64.powi(i32::from(s.unsigned_abs()))
                };
                Val::F64(scaled)
            }
        }
        DataType::Utf8 => Val::Str(a.as_string::<i32>().value(i).to_string()),
        DataType::LargeUtf8 => Val::Str(a.as_string::<i64>().value(i).to_string()),
        DataType::Utf8View => Val::Str(a.as_string_view().value(i).to_string()),
        DataType::Binary => Val::Bin(a.as_binary::<i32>().value(i).to_vec()),
        DataType::LargeBinary => Val::Bin(a.as_binary::<i64>().value(i).to_vec()),
        DataType::BinaryView => Val::Bin(a.as_binary_view().value(i).to_vec()),
        DataType::FixedSizeBinary(_) => Val::Bin(a.as_fixed_size_binary().value(i).to_vec()),
        DataType::Date32 => Val::Date32(a.as_primitive::<Date32Type>().value(i)),
        DataType::Date64 => Val::Date64(a.as_primitive::<Date64Type>().value(i)),
        DataType::Time32(TimeUnit::Second) => Val::Time32(
            a.as_primitive::<Time32SecondType>().value(i),
            TimeUnit::Second,
        ),
        DataType::Time32(TimeUnit::Millisecond) => Val::Time32(
            a.as_primitive::<Time32MillisecondType>().value(i),
            TimeUnit::Millisecond,
        ),
        DataType::Time64(TimeUnit::Microsecond) => Val::Time64(
            a.as_primitive::<Time64MicrosecondType>().value(i),
            TimeUnit::Microsecond,
        ),
        DataType::Time64(TimeUnit::Nanosecond) => Val::Time64(
            a.as_primitive::<Time64NanosecondType>().value(i),
            TimeUnit::Nanosecond,
        ),
        DataType::Timestamp(u, tz) => {
            let v = match u {
                TimeUnit::Second => a.as_primitive::<TimestampSecondType>().value(i),
                TimeUnit::Millisecond => a.as_primitive::<TimestampMillisecondType>().value(i),
                TimeUnit::Microsecond => a.as_primitive::<TimestampMicrosecondType>().value(i),
                TimeUnit::Nanosecond => a.as_primitive::<TimestampNanosecondType>().value(i),
            };
            Val::Timestamp(v, *u, tz.clone())
        }
        DataType::Duration(u) => {
            let v = match u {
                TimeUnit::Second => a.as_primitive::<DurationSecondType>().value(i),
                TimeUnit::Millisecond => a.as_primitive::<DurationMillisecondType>().value(i),
                TimeUnit::Microsecond => a.as_primitive::<DurationMicrosecondType>().value(i),
                TimeUnit::Nanosecond => a.as_primitive::<DurationNanosecondType>().value(i),
            };
            Val::Duration(v, *u)
        }
        DataType::Interval(IntervalUnit::YearMonth) => {
            let m = a.as_primitive::<IntervalYearMonthType>().value(i);
            Val::Interval(IntervalVal {
                months: m,
                days: 0,
                nanos: 0,
            })
        }
        DataType::Interval(IntervalUnit::DayTime) => {
            let dt = a.as_primitive::<IntervalDayTimeType>().value(i);
            Val::Interval(IntervalVal {
                months: 0,
                days: dt.days,
                nanos: i64::from(dt.milliseconds) * 1_000_000,
            })
        }
        DataType::Interval(IntervalUnit::MonthDayNano) => {
            let m = a.as_primitive::<IntervalMonthDayNanoType>().value(i);
            Val::Interval(IntervalVal {
                months: m.months,
                days: m.days,
                nanos: m.nanoseconds,
            })
        }
        DataType::List(_) => Val::List(a.as_list::<i32>().value(i)),
        DataType::LargeList(_) => Val::List(a.as_list::<i64>().value(i)),
        DataType::FixedSizeList(..) => Val::List(a.as_fixed_size_list().value(i)),
        DataType::Struct(fields) => {
            let sa = a.as_struct();
            let items = fields
                .iter()
                .zip(sa.columns())
                .map(|(f, c)| (f.name().clone(), array_get(c.as_ref(), i)))
                .collect();
            Val::Struct(items, fields.clone())
        }
        DataType::Map(field, _) => {
            let ma = a.as_map();
            let entries = ma.value(i);
            let keys = entries.column(0);
            let vals = entries.column(1);
            let pairs = (0..entries.len())
                .map(|j| (array_get(keys.as_ref(), j), array_get(vals.as_ref(), j)))
                .collect();
            Val::Map(pairs, Arc::clone(field))
        }
        DataType::Dictionary(..) => match dictionary_key_index(a, i) {
            Some(k) => {
                let values = a.as_any_dictionary().values();
                if k < values.len() {
                    array_get(values.as_ref(), k)
                } else {
                    Val::Null
                }
            }
            None => Val::Null,
        },
        _ => Val::Null,
    }
}

fn dictionary_key_index(a: &dyn Array, i: usize) -> Option<usize> {
    if a.is_null(i) {
        return None;
    }
    let DataType::Dictionary(key_type, _) = a.data_type() else {
        return None;
    };
    match key_type.as_ref() {
        DataType::Int8 => usize::try_from(a.as_dictionary::<Int8Type>().keys().value(i)).ok(),
        DataType::Int16 => usize::try_from(a.as_dictionary::<Int16Type>().keys().value(i)).ok(),
        DataType::Int32 => usize::try_from(a.as_dictionary::<Int32Type>().keys().value(i)).ok(),
        DataType::Int64 => usize::try_from(a.as_dictionary::<Int64Type>().keys().value(i)).ok(),
        DataType::UInt8 => Some(usize::from(a.as_dictionary::<UInt8Type>().keys().value(i))),
        DataType::UInt16 => Some(usize::from(a.as_dictionary::<UInt16Type>().keys().value(i))),
        DataType::UInt32 => usize::try_from(a.as_dictionary::<UInt32Type>().keys().value(i)).ok(),
        DataType::UInt64 => usize::try_from(a.as_dictionary::<UInt64Type>().keys().value(i)).ok(),
        _ => None,
    }
}

/// Builds an Arrow array of `len` copies of `val` with type `dt`, verifying
/// estimated memory usage against `pool` before allocating.
pub fn scalar_to_array_checked(
    val: &Val,
    dt: &DataType,
    len: usize,
    pool: &Arc<super::memory::MemoryPool>,
) -> Result<ArrayRef, EngineError> {
    if len == 0 {
        return Ok(new_empty_array(dt));
    }
    if val.is_null() {
        let _guard = pool.reserve(len.saturating_mul(8))?;
        return Ok(new_null_array(dt, len));
    }
    let per_row = match val {
        Val::Str(s) => s.len().saturating_add(8),
        Val::Bin(b) => b.len().saturating_add(8),
        Val::List(a) => a
            .to_data()
            .get_slice_memory_size()
            .unwrap_or_else(|_| a.get_array_memory_size())
            .saturating_add(8),
        Val::Struct(..) | Val::Map(..) => val.approx_bytes(),
        _ => 16,
    };
    let est = len.saturating_mul(per_row);
    let _guard = pool.reserve(est)?;
    scalar_to_array(val, dt, len)
}

/// Builds an Arrow array of `len` copies of `val` with type `dt`.
pub fn scalar_to_array(val: &Val, dt: &DataType, len: usize) -> Result<ArrayRef, EngineError> {
    if len == 0 {
        return Ok(new_empty_array(dt));
    }
    if val.is_null() {
        return Ok(new_null_array(dt, len));
    }
    let vals = vec![val.clone(); len];
    vals_to_array(&vals, dt)
}

/// Builds an Arrow array from a slice of [`Val`]s with target [`DataType`].
pub fn vals_to_array(vals: &[Val], dt: &DataType) -> Result<ArrayRef, EngineError> {
    let n = vals.len();
    if n == 0 {
        return Ok(new_empty_array(dt));
    }
    match dt {
        DataType::Null => Ok(Arc::new(NullArray::new(n))),
        DataType::Boolean => {
            let mut b = BooleanBuilder::with_capacity(n);
            for v in vals {
                match v {
                    Val::Null => b.append_null(),
                    Val::Bool(x) => b.append_value(*x),
                    other => match cast_val(other, dt, false)? {
                        Val::Bool(x) => b.append_value(x),
                        _ => b.append_null(),
                    },
                }
            }
            Ok(Arc::new(b.finish()))
        }
        DataType::Int8 => build_prim::<Int8Type>(vals, dt, |v| match v {
            Val::I8(x) => Some(*x),
            _ => None,
        }),
        DataType::Int16 => build_prim::<Int16Type>(vals, dt, |v| match v {
            Val::I16(x) => Some(*x),
            _ => None,
        }),
        DataType::Int32 => build_prim::<Int32Type>(vals, dt, |v| match v {
            Val::I32(x) => Some(*x),
            _ => None,
        }),
        DataType::Int64 => build_prim::<Int64Type>(vals, dt, |v| match v {
            Val::I64(x) => Some(*x),
            _ => None,
        }),
        DataType::UInt8 => build_prim::<UInt8Type>(vals, dt, |v| match v {
            Val::U8(x) => Some(*x),
            _ => None,
        }),
        DataType::UInt16 => build_prim::<UInt16Type>(vals, dt, |v| match v {
            Val::U16(x) => Some(*x),
            _ => None,
        }),
        DataType::UInt32 => build_prim::<UInt32Type>(vals, dt, |v| match v {
            Val::U32(x) => Some(*x),
            _ => None,
        }),
        DataType::UInt64 => build_prim::<UInt64Type>(vals, dt, |v| match v {
            Val::U64(x) => Some(*x),
            _ => None,
        }),
        DataType::Float32 => build_prim::<Float32Type>(vals, dt, |v| match v {
            Val::F32(x) => Some(*x),
            _ => None,
        }),
        DataType::Float64 => build_prim::<Float64Type>(vals, dt, |v| match v {
            Val::F64(x) => Some(*x),
            _ => None,
        }),
        DataType::Decimal128(p, s) => {
            let mut b = Decimal128Builder::with_capacity(n);
            for v in vals {
                match v {
                    Val::Null => b.append_null(),
                    Val::Decimal128(x, _, vs) if vs == s => b.append_value(*x),
                    other => match cast_val(other, dt, false)? {
                        Val::Decimal128(x, _, _) => b.append_value(x),
                        _ => b.append_null(),
                    },
                }
            }
            Ok(Arc::new(b.finish().with_precision_and_scale(*p, *s)?))
        }
        DataType::Utf8 | DataType::Utf8View => {
            let mut b = StringBuilder::new();
            for v in vals {
                match v {
                    Val::Null => b.append_null(),
                    Val::Str(s) => b.append_value(s),
                    other => match cast_val(other, &DataType::Utf8, false)? {
                        Val::Str(s) => b.append_value(s),
                        _ => b.append_null(),
                    },
                }
            }
            Ok(Arc::new(b.finish()))
        }
        DataType::LargeUtf8 => {
            let mut b = LargeStringBuilder::new();
            for v in vals {
                match v {
                    Val::Null => b.append_null(),
                    Val::Str(s) => b.append_value(s),
                    other => match cast_val(other, &DataType::Utf8, false)? {
                        Val::Str(s) => b.append_value(s),
                        _ => b.append_null(),
                    },
                }
            }
            Ok(Arc::new(b.finish()))
        }
        DataType::Binary | DataType::BinaryView => {
            let mut b = BinaryBuilder::new();
            for v in vals {
                match v {
                    Val::Null => b.append_null(),
                    Val::Bin(bytes) => b.append_value(bytes),
                    Val::Str(s) => b.append_value(s.as_bytes()),
                    _ => b.append_null(),
                }
            }
            Ok(Arc::new(b.finish()))
        }
        DataType::LargeBinary => {
            let mut b = LargeBinaryBuilder::new();
            for v in vals {
                match v {
                    Val::Null => b.append_null(),
                    Val::Bin(bytes) => b.append_value(bytes),
                    Val::Str(s) => b.append_value(s.as_bytes()),
                    _ => b.append_null(),
                }
            }
            Ok(Arc::new(b.finish()))
        }
        DataType::Date32 => build_prim::<Date32Type>(vals, dt, |v| match v {
            Val::Date32(x) => Some(*x),
            _ => None,
        }),
        DataType::Date64 => build_prim::<Date64Type>(vals, dt, |v| match v {
            Val::Date64(x) => Some(*x),
            _ => None,
        }),
        DataType::Time32(TimeUnit::Second) => {
            build_prim::<Time32SecondType>(vals, dt, |v| match v {
                Val::Time32(x, TimeUnit::Second) => Some(*x),
                _ => None,
            })
        }
        DataType::Time32(TimeUnit::Millisecond) => {
            build_prim::<Time32MillisecondType>(vals, dt, |v| match v {
                Val::Time32(x, TimeUnit::Millisecond) => Some(*x),
                _ => None,
            })
        }
        DataType::Time64(TimeUnit::Microsecond) => {
            build_prim::<Time64MicrosecondType>(vals, dt, |v| match v {
                Val::Time64(x, TimeUnit::Microsecond) => Some(*x),
                _ => None,
            })
        }
        DataType::Time64(TimeUnit::Nanosecond) => {
            build_prim::<Time64NanosecondType>(vals, dt, |v| match v {
                Val::Time64(x, TimeUnit::Nanosecond) => Some(*x),
                _ => None,
            })
        }
        DataType::Timestamp(u, tz) => {
            let arr: ArrayRef = match u {
                TimeUnit::Second => {
                    let mut b = TimestampSecondBuilder::with_capacity(n);
                    for v in vals {
                        append_ts(&mut b, v, *u)?;
                    }
                    let a = b.finish();
                    Arc::new(match tz {
                        Some(z) => a.with_timezone(z.clone()),
                        None => a,
                    })
                }
                TimeUnit::Millisecond => {
                    let mut b = TimestampMillisecondBuilder::with_capacity(n);
                    for v in vals {
                        append_ts(&mut b, v, *u)?;
                    }
                    let a = b.finish();
                    Arc::new(match tz {
                        Some(z) => a.with_timezone(z.clone()),
                        None => a,
                    })
                }
                TimeUnit::Microsecond => {
                    let mut b = TimestampMicrosecondBuilder::with_capacity(n);
                    for v in vals {
                        append_ts(&mut b, v, *u)?;
                    }
                    let a = b.finish();
                    Arc::new(match tz {
                        Some(z) => a.with_timezone(z.clone()),
                        None => a,
                    })
                }
                TimeUnit::Nanosecond => {
                    let mut b = TimestampNanosecondBuilder::with_capacity(n);
                    for v in vals {
                        append_ts(&mut b, v, *u)?;
                    }
                    let a = b.finish();
                    Arc::new(match tz {
                        Some(z) => a.with_timezone(z.clone()),
                        None => a,
                    })
                }
            };
            Ok(arr)
        }
        DataType::Duration(u) => match u {
            TimeUnit::Second => build_prim::<DurationSecondType>(vals, dt, |v| match v {
                Val::Duration(x, TimeUnit::Second) => Some(*x),
                _ => None,
            }),
            TimeUnit::Millisecond => build_prim::<DurationMillisecondType>(vals, dt, |v| match v {
                Val::Duration(x, TimeUnit::Millisecond) => Some(*x),
                _ => None,
            }),
            TimeUnit::Microsecond => build_prim::<DurationMicrosecondType>(vals, dt, |v| match v {
                Val::Duration(x, TimeUnit::Microsecond) => Some(*x),
                _ => None,
            }),
            TimeUnit::Nanosecond => build_prim::<DurationNanosecondType>(vals, dt, |v| match v {
                Val::Duration(x, TimeUnit::Nanosecond) => Some(*x),
                _ => None,
            }),
        },
        DataType::Interval(_) => {
            let mut b = IntervalMonthDayNanoBuilder::with_capacity(n);
            for v in vals {
                match v {
                    Val::Null => b.append_null(),
                    Val::Interval(iv) => {
                        b.append_value(IntervalMonthDayNano::new(iv.months, iv.days, iv.nanos))
                    }
                    _ => b.append_null(),
                }
            }
            Ok(Arc::new(b.finish()))
        }
        DataType::List(field) => {
            let mut offsets = Vec::with_capacity(n + 1);
            offsets.push(0i32);
            let mut validity = Vec::with_capacity(n);
            let mut children: Vec<ArrayRef> = Vec::new();
            let mut cur: i32 = 0;
            for v in vals {
                match v {
                    Val::Null => {
                        validity.push(false);
                        offsets.push(cur);
                    }
                    Val::List(arr) => {
                        validity.push(true);
                        let arr = if arr.data_type() == field.data_type() {
                            Arc::clone(arr)
                        } else {
                            cast_array(arr, field.data_type())?
                        };
                        cur = cur.checked_add(arr.len() as i32).ok_or_else(|| {
                            EngineError::ResourcesExhausted("list offset overflow".into())
                        })?;
                        offsets.push(cur);
                        children.push(arr);
                    }
                    _ => {
                        validity.push(false);
                        offsets.push(cur);
                    }
                }
            }
            let flat: ArrayRef = if children.is_empty() {
                new_empty_array(field.data_type())
            } else if children.len() == 1 {
                children.pop().unwrap()
            } else {
                let refs: Vec<&dyn Array> = children.iter().map(|a| a.as_ref()).collect();
                arrow_select::concat::concat(&refs)?
            };
            let nulls = validity
                .iter()
                .any(|&v| !v)
                .then(|| NullBuffer::from(validity));
            let list = ListArray::try_new(
                Arc::clone(field),
                OffsetBuffer::new(offsets.into()),
                flat,
                nulls,
            )?;
            Ok(Arc::new(list))
        }
        DataType::LargeList(field) => {
            let mut offsets = Vec::with_capacity(n + 1);
            offsets.push(0i64);
            let mut validity = Vec::with_capacity(n);
            let mut children: Vec<ArrayRef> = Vec::new();
            let mut cur: i64 = 0;
            for v in vals {
                match v {
                    Val::Null => {
                        validity.push(false);
                        offsets.push(cur);
                    }
                    Val::List(arr) => {
                        validity.push(true);
                        let arr = if arr.data_type() == field.data_type() {
                            Arc::clone(arr)
                        } else {
                            cast_array(arr, field.data_type())?
                        };
                        cur += arr.len() as i64;
                        offsets.push(cur);
                        children.push(arr);
                    }
                    _ => {
                        validity.push(false);
                        offsets.push(cur);
                    }
                }
            }
            let flat: ArrayRef = if children.is_empty() {
                new_empty_array(field.data_type())
            } else if children.len() == 1 {
                children.pop().unwrap()
            } else {
                let refs: Vec<&dyn Array> = children.iter().map(|a| a.as_ref()).collect();
                arrow_select::concat::concat(&refs)?
            };
            let nulls = validity
                .iter()
                .any(|&v| !v)
                .then(|| NullBuffer::from(validity));
            let list = LargeListArray::try_new(
                Arc::clone(field),
                OffsetBuffer::new(offsets.into()),
                flat,
                nulls,
            )?;
            Ok(Arc::new(list))
        }
        DataType::Struct(fields) => {
            let mut validity = Vec::with_capacity(n);
            let mut cols: Vec<Vec<Val>> =
                (0..fields.len()).map(|_| Vec::with_capacity(n)).collect();
            for v in vals {
                match v {
                    Val::Null => {
                        validity.push(false);
                        for col in &mut cols {
                            col.push(Val::Null);
                        }
                    }
                    Val::Struct(items, _) => {
                        validity.push(true);
                        for (ci, f) in fields.iter().enumerate() {
                            let fv = items
                                .iter()
                                .find(|(k, _)| k == f.name())
                                .map(|(_, v)| v.clone())
                                .unwrap_or(Val::Null);
                            cols[ci].push(fv);
                        }
                    }
                    _ => {
                        validity.push(false);
                        for col in &mut cols {
                            col.push(Val::Null);
                        }
                    }
                }
            }
            let arrays: Vec<ArrayRef> = fields
                .iter()
                .zip(cols)
                .map(|(f, col)| vals_to_array(&col, f.data_type()))
                .collect::<Result<_, _>>()?;
            let nulls = validity
                .iter()
                .any(|&v| !v)
                .then(|| NullBuffer::from(validity));
            Ok(Arc::new(StructArray::try_new(
                fields.clone(),
                arrays,
                nulls,
            )?))
        }
        DataType::Dictionary(_, inner) => vals_to_array(vals, inner),
        other => Err(EngineError::Execution(format!(
            "unsupported output column type {other}"
        ))),
    }
}

fn rescale_nanos_i128(ns: i128, unit: TimeUnit) -> Result<i64, EngineError> {
    let scaled = match unit {
        TimeUnit::Second => ns / 1_000_000_000,
        TimeUnit::Millisecond => ns / 1_000_000,
        TimeUnit::Microsecond => ns / 1_000,
        TimeUnit::Nanosecond => ns,
    };
    i64::try_from(scaled).map_err(|_| EngineError::Execution("timestamp out of range".into()))
}

fn append_ts<T: ArrowTimestampType>(
    b: &mut PrimitiveBuilder<T>,
    v: &Val,
    unit: TimeUnit,
) -> Result<(), EngineError> {
    match v {
        Val::Null => b.append_null(),
        Val::Timestamp(x, vu, _) if *vu == unit => b.append_value(*x),
        Val::Timestamp(x, vu, _) => {
            let ns = ts_to_nanos_i128(*x, *vu);
            b.append_value(rescale_nanos_i128(ns, unit)?);
        }
        other => match cast_val(other, &DataType::Timestamp(unit, None), false)? {
            Val::Timestamp(x, _, _) => b.append_value(x),
            _ => b.append_null(),
        },
    }
    Ok(())
}

fn build_prim<T: ArrowPrimitiveType>(
    vals: &[Val],
    dt: &DataType,
    extract: impl Fn(&Val) -> Option<T::Native>,
) -> Result<ArrayRef, EngineError> {
    let mut b = PrimitiveBuilder::<T>::with_capacity(vals.len());
    for v in vals {
        if v.is_null() {
            b.append_null();
        } else if let Some(x) = extract(v) {
            b.append_value(x);
        } else {
            let c = cast_val(v, dt, false)?;
            match extract(&c) {
                Some(x) => b.append_value(x),
                None => b.append_null(),
            }
        }
    }
    Ok(Arc::new(b.finish()))
}

pub fn is_signed_int(dt: &DataType) -> bool {
    matches!(
        dt,
        DataType::Int8 | DataType::Int16 | DataType::Int32 | DataType::Int64
    )
}

pub fn is_unsigned_int(dt: &DataType) -> bool {
    matches!(
        dt,
        DataType::UInt8 | DataType::UInt16 | DataType::UInt32 | DataType::UInt64
    )
}

pub fn is_integer(dt: &DataType) -> bool {
    is_signed_int(dt) || is_unsigned_int(dt)
}

pub fn is_float(dt: &DataType) -> bool {
    matches!(
        dt,
        DataType::Float16 | DataType::Float32 | DataType::Float64
    )
}

pub fn is_numeric(dt: &DataType) -> bool {
    is_integer(dt)
        || is_float(dt)
        || matches!(dt, DataType::Decimal128(..) | DataType::Decimal256(..))
}

/// Binary numeric coercion matching DataFusion + exact mixed-signedness decimal widening.
pub fn coerce_numeric(a: &DataType, b: &DataType) -> Option<DataType> {
    use DataType::*;
    if a == b && is_numeric(a) {
        return Some(a.clone());
    }
    if matches!(a, Null) && is_numeric(b) {
        return Some(b.clone());
    }
    if matches!(b, Null) && is_numeric(a) {
        return Some(a.clone());
    }
    if !is_numeric(a) || !is_numeric(b) {
        return None;
    }
    match (a, b) {
        (Float64, _) | (_, Float64) => Some(Float64),
        (Float32, Int64 | UInt64 | Decimal128(..) | Decimal256(..))
        | (Int64 | UInt64 | Decimal128(..) | Decimal256(..), Float32) => Some(Float64),
        (Float32, _) | (_, Float32) => Some(Float32),
        (Decimal128(p1, s1), Decimal128(p2, s2)) => {
            let s = (*s1).max(*s2);
            let int_digits = ((*p1 as i16 - *s1 as i16).max(*p2 as i16 - *s2 as i16)).max(0);
            let p = (int_digits + i16::from(s)).clamp(1, 38) as u8;
            Some(Decimal128(p, s))
        }
        (Decimal128(p, s), other) | (other, Decimal128(p, s)) if is_integer(other) => {
            let ip = int_precision(other);
            let int_digits = (*p as i16 - *s as i16).max(ip as i16);
            let np = (int_digits + i16::from(*s)).clamp(1, 38) as u8;
            Some(Decimal128(np, *s))
        }
        // Signed + Signed
        (Int8 | Int16 | Int32 | Int64, Int8 | Int16 | Int32 | Int64) => {
            let bits = int_bits(a).max(int_bits(b));
            Some(signed_of_bits(bits))
        }
        // Unsigned + Unsigned
        (UInt8 | UInt16 | UInt32 | UInt64, UInt8 | UInt16 | UInt32 | UInt64) => {
            let bits = int_bits(a).max(int_bits(b));
            Some(unsigned_of_bits(bits))
        }
        // Mixed Signed + Unsigned
        (s, u) if is_signed_int(s) && is_unsigned_int(u) => mixed_int_coercion(s, u),
        (u, s) if is_unsigned_int(u) && is_signed_int(s) => mixed_int_coercion(s, u),
        _ => Some(Float64),
    }
}

fn int_bits(dt: &DataType) -> u8 {
    match dt {
        DataType::Int8 | DataType::UInt8 => 8,
        DataType::Int16 | DataType::UInt16 => 16,
        DataType::Int32 | DataType::UInt32 => 32,
        _ => 64,
    }
}

fn int_precision(dt: &DataType) -> u8 {
    match dt {
        DataType::Int8 | DataType::UInt8 => 3,
        DataType::Int16 | DataType::UInt16 => 5,
        DataType::Int32 | DataType::UInt32 => 10,
        _ => 20,
    }
}

fn signed_of_bits(bits: u8) -> DataType {
    match bits {
        8 => DataType::Int8,
        16 => DataType::Int16,
        32 => DataType::Int32,
        _ => DataType::Int64,
    }
}

fn unsigned_of_bits(bits: u8) -> DataType {
    match bits {
        8 => DataType::UInt8,
        16 => DataType::UInt16,
        32 => DataType::UInt32,
        _ => DataType::UInt64,
    }
}

fn mixed_int_coercion(signed: &DataType, unsigned: &DataType) -> Option<DataType> {
    let sb = int_bits(signed);
    let ub = int_bits(unsigned);
    if ub < 64 {
        Some(signed_of_bits(sb.max(ub * 2)))
    } else {
        // Signed + UInt64 cannot fit losslessly in any 64-bit integer: widen to Decimal128(20, 0).
        Some(DataType::Decimal128(20, 0))
    }
}

/// Coerces two types for SQL comparisons (`=`, `<>`, `<`, `<=`, `>`, `>=`,
/// `BETWEEN`, `IN`, `IS DISTINCT FROM`, join keys, simple `CASE`).
pub fn coerce_comparison(a: &DataType, b: &DataType) -> Result<DataType, EngineError> {
    let a = unwrap_dict(a);
    let b = unwrap_dict(b);
    if a == b {
        return Ok(a.clone());
    }
    if matches!(a, DataType::Null) {
        return Ok(b.clone());
    }
    if matches!(b, DataType::Null) {
        return Ok(a.clone());
    }
    if let Some(n) = coerce_numeric(a, b) {
        return Ok(n);
    }
    let is_str =
        |t: &DataType| matches!(t, DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View);
    let is_bin = |t: &DataType| {
        matches!(
            t,
            DataType::Binary
                | DataType::LargeBinary
                | DataType::BinaryView
                | DataType::FixedSizeBinary(_)
        )
    };
    if is_str(a) && is_str(b) {
        return Ok(DataType::Utf8);
    }
    if is_bin(a) && is_bin(b) {
        return Ok(DataType::Binary);
    }
    if is_numeric(a) && is_str(b) {
        return Ok(a.clone());
    }
    if is_str(a) && is_numeric(b) {
        return Ok(b.clone());
    }
    match (a, b) {
        (DataType::Boolean, t) | (t, DataType::Boolean) if is_str(t) => Ok(DataType::Boolean),
        (DataType::Date32 | DataType::Date64, DataType::Date32 | DataType::Date64) => {
            Ok(DataType::Date64)
        }
        (DataType::Date32 | DataType::Date64, DataType::Timestamp(u, tz))
        | (DataType::Timestamp(u, tz), DataType::Date32 | DataType::Date64) => {
            Ok(DataType::Timestamp(*u, tz.clone()))
        }
        (DataType::Timestamp(u1, tz1), DataType::Timestamp(u2, tz2)) => {
            let u = match (*u1, *u2) {
                (TimeUnit::Nanosecond, _) | (_, TimeUnit::Nanosecond) => TimeUnit::Nanosecond,
                (TimeUnit::Microsecond, _) | (_, TimeUnit::Microsecond) => TimeUnit::Microsecond,
                (TimeUnit::Millisecond, _) | (_, TimeUnit::Millisecond) => TimeUnit::Millisecond,
                _ => TimeUnit::Second,
            };
            Ok(DataType::Timestamp(u, tz1.clone().or_else(|| tz2.clone())))
        }
        (DataType::Time32(_) | DataType::Time64(_), DataType::Time32(_) | DataType::Time64(_)) => {
            Ok(DataType::Time64(TimeUnit::Nanosecond))
        }
        (DataType::Duration(_), DataType::Duration(_)) => {
            Ok(DataType::Duration(TimeUnit::Nanosecond))
        }
        (DataType::Date32, t) | (t, DataType::Date32) if is_str(t) => Ok(DataType::Date32),
        (DataType::Date64, t) | (t, DataType::Date64) if is_str(t) => Ok(DataType::Date64),
        (DataType::Timestamp(u, tz), t) | (t, DataType::Timestamp(u, tz)) if is_str(t) => {
            Ok(DataType::Timestamp(*u, tz.clone()))
        }
        (DataType::Time32(_) | DataType::Time64(_), t)
        | (t, DataType::Time32(_) | DataType::Time64(_))
            if is_str(t) =>
        {
            Ok(DataType::Time64(TimeUnit::Nanosecond))
        }
        (DataType::Interval(_), DataType::Interval(_)) => {
            Ok(DataType::Interval(IntervalUnit::MonthDayNano))
        }
        (
            DataType::List(f1) | DataType::LargeList(f1) | DataType::FixedSizeList(f1, _),
            DataType::List(f2) | DataType::LargeList(f2) | DataType::FixedSizeList(f2, _),
        ) => {
            let inner = coerce_comparison(f1.data_type(), f2.data_type())?;
            Ok(DataType::List(Arc::new(Field::new("item", inner, true))))
        }
        (DataType::Struct(f1), DataType::Struct(f2)) if f1.len() == f2.len() => Ok(a.clone()),
        (DataType::Map(..), DataType::Map(..)) => Ok(a.clone()),
        _ => Err(EngineError::Plan(format!(
            "Cannot compare values of types {a} and {b}"
        ))),
    }
}

fn unwrap_dict(dt: &DataType) -> &DataType {
    match dt {
        DataType::Dictionary(_, inner) => unwrap_dict(inner),
        other => other,
    }
}

/// Coerces two arbitrary types (for `CASE`, `COALESCE`, `UNION`, `VALUES`, comparisons).
pub fn coerce_common(a: &DataType, b: &DataType) -> DataType {
    if a == b {
        return a.clone();
    }
    if matches!(a, DataType::Null) {
        return b.clone();
    }
    if matches!(b, DataType::Null) {
        return a.clone();
    }
    if let Some(n) = coerce_numeric(a, b) {
        return n;
    }
    match (a, b) {
        (
            DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View,
            DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View,
        ) => DataType::Utf8,
        (DataType::Date32 | DataType::Date64, DataType::Timestamp(u, tz))
        | (DataType::Timestamp(u, tz), DataType::Date32 | DataType::Date64) => {
            DataType::Timestamp(*u, tz.clone())
        }
        (DataType::Timestamp(u1, tz1), DataType::Timestamp(u2, tz2)) => {
            let u = match (*u1, *u2) {
                (TimeUnit::Nanosecond, _) | (_, TimeUnit::Nanosecond) => TimeUnit::Nanosecond,
                (TimeUnit::Microsecond, _) | (_, TimeUnit::Microsecond) => TimeUnit::Microsecond,
                (TimeUnit::Millisecond, _) | (_, TimeUnit::Millisecond) => TimeUnit::Millisecond,
                _ => TimeUnit::Second,
            };
            DataType::Timestamp(u, tz1.clone().or_else(|| tz2.clone()))
        }
        (DataType::Date32, DataType::Utf8) | (DataType::Utf8, DataType::Date32) => DataType::Date32,
        (DataType::Timestamp(u, tz), DataType::Utf8)
        | (DataType::Utf8, DataType::Timestamp(u, tz)) => DataType::Timestamp(*u, tz.clone()),
        (DataType::Utf8, _) | (_, DataType::Utf8) => DataType::Utf8,
        _ => a.clone(),
    }
}

/// Casts an entire Arrow array to `target`.
pub fn cast_array(arr: &ArrayRef, target: &DataType) -> Result<ArrayRef, EngineError> {
    if arr.data_type() == target {
        return Ok(Arc::clone(arr));
    }
    let vals: Vec<Val> = (0..arr.len())
        .map(|i| cast_val(&array_get(arr.as_ref(), i), target, false))
        .collect::<Result<_, _>>()?;
    vals_to_array(&vals, target)
}

/// Casts a single [`Val`] to `target` with checked overflow and clear error messages.
pub fn cast_val(v: &Val, target: &DataType, try_cast: bool) -> Result<Val, EngineError> {
    if v.is_null() {
        return Ok(Val::Null);
    }
    let res = cast_val_inner(v, target);
    if try_cast && res.is_err() {
        Ok(Val::Null)
    } else {
        res
    }
}

fn cast_val_inner(v: &Val, target: &DataType) -> Result<Val, EngineError> {
    if &v.data_type() == target {
        return Ok(v.clone());
    }
    match target {
        DataType::Null => Ok(Val::Null),
        DataType::Boolean => match v {
            Val::Bool(b) => Ok(Val::Bool(*b)),
            Val::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "t" | "1" | "yes" | "y" | "on" => Ok(Val::Bool(true)),
                "false" | "f" | "0" | "no" | "n" | "off" => Ok(Val::Bool(false)),
                _ => Err(EngineError::Execution(format!(
                    "Cannot cast string '{s}' to Boolean"
                ))),
            },
            _ if v.as_i128().is_some() => Ok(Val::Bool(v.as_i128().unwrap() != 0)),
            _ if v.as_f64().is_some() => Ok(Val::Bool(v.as_f64().unwrap() != 0.0)),
            _ => Err(EngineError::Execution("Can't cast value to Boolean".into())),
        },
        DataType::Int8 => cast_to_int(v, "Int8", i128::from(i8::MIN), i128::from(i8::MAX))
            .map(|n| Val::I8(n as i8)),
        DataType::Int16 => cast_to_int(v, "Int16", i128::from(i16::MIN), i128::from(i16::MAX))
            .map(|n| Val::I16(n as i16)),
        DataType::Int32 => cast_to_int(v, "Int32", i128::from(i32::MIN), i128::from(i32::MAX))
            .map(|n| Val::I32(n as i32)),
        DataType::Int64 => cast_to_int(v, "Int64", i128::from(i64::MIN), i128::from(i64::MAX))
            .map(|n| Val::I64(n as i64)),
        DataType::UInt8 => {
            cast_to_int(v, "UInt8", 0, i128::from(u8::MAX)).map(|n| Val::U8(n as u8))
        }
        DataType::UInt16 => {
            cast_to_int(v, "UInt16", 0, i128::from(u16::MAX)).map(|n| Val::U16(n as u16))
        }
        DataType::UInt32 => {
            cast_to_int(v, "UInt32", 0, i128::from(u32::MAX)).map(|n| Val::U32(n as u32))
        }
        DataType::UInt64 => {
            cast_to_int(v, "UInt64", 0, i128::from(u64::MAX)).map(|n| Val::U64(n as u64))
        }
        DataType::Float32 => cast_to_f64(v, "Float32").map(|f| Val::F32(f as f32)),
        DataType::Float64 => cast_to_f64(v, "Float64").map(Val::F64),
        DataType::Decimal128(p, s) => cast_to_decimal(v, *p, *s),
        DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => Ok(Val::Str(val_to_string(v))),
        DataType::Binary | DataType::LargeBinary | DataType::BinaryView => match v {
            Val::Bin(b) => Ok(Val::Bin(b.clone())),
            Val::Str(s) => Ok(Val::Bin(s.as_bytes().to_vec())),
            _ => Err(EngineError::Execution("Can't cast value to Binary".into())),
        },
        DataType::Date32 => match v {
            Val::Date32(d) => Ok(Val::Date32(*d)),
            Val::Date64(ms) => Ok(Val::Date32((*ms / 86_400_000) as i32)),
            Val::Timestamp(t, u, _) => {
                let dt = ts_to_naive_dt(*t, *u).ok_or_else(|| {
                    EngineError::Execution("Can't cast timestamp to Date32".into())
                })?;
                Ok(Val::Date32(naive_to_date32(dt.date())))
            }
            Val::Str(s) => parse_date32(s).map(Val::Date32),
            _ => Err(EngineError::Execution("Can't cast value to Date32".into())),
        },
        DataType::Time32(u) => match v {
            Val::Time32(t, vu) => {
                let ns = time_to_nanos(i64::from(*t), *vu);
                let out = match u {
                    TimeUnit::Second => ns / 1_000_000_000,
                    TimeUnit::Millisecond => ns / 1_000_000,
                    _ => {
                        return Err(EngineError::Execution(format!(
                            "Can't cast value to Time32({u:?})"
                        )));
                    }
                };
                let out = i32::try_from(out)
                    .map_err(|_| EngineError::Execution("time out of range".into()))?;
                Ok(Val::Time32(out, *u))
            }
            Val::Time64(t, vu) => {
                let ns = time_to_nanos(*t, *vu);
                let out = match u {
                    TimeUnit::Second => ns / 1_000_000_000,
                    TimeUnit::Millisecond => ns / 1_000_000,
                    _ => {
                        return Err(EngineError::Execution(format!(
                            "Can't cast value to Time32({u:?})"
                        )));
                    }
                };
                let out = i32::try_from(out)
                    .map_err(|_| EngineError::Execution("time out of range".into()))?;
                Ok(Val::Time32(out, *u))
            }
            Val::Str(s) => {
                let ns = parse_time64_nanos(s)?;
                let out = match u {
                    TimeUnit::Second => ns / 1_000_000_000,
                    TimeUnit::Millisecond => ns / 1_000_000,
                    _ => {
                        return Err(EngineError::Execution(format!(
                            "Can't cast value to Time32({u:?})"
                        )));
                    }
                };
                let out = i32::try_from(out)
                    .map_err(|_| EngineError::Execution("time out of range".into()))?;
                Ok(Val::Time32(out, *u))
            }
            _ => Err(EngineError::Execution("Can't cast value to Time".into())),
        },
        DataType::Time64(u) => match v {
            Val::Time32(t, vu) => Ok(Val::Time64(
                match u {
                    TimeUnit::Microsecond => time_to_nanos(i64::from(*t), *vu) / 1_000,
                    _ => time_to_nanos(i64::from(*t), *vu),
                },
                *u,
            )),
            Val::Time64(t, vu) => Ok(Val::Time64(
                match u {
                    TimeUnit::Microsecond => time_to_nanos(*t, *vu) / 1_000,
                    _ => time_to_nanos(*t, *vu),
                },
                *u,
            )),
            Val::Str(s) => {
                let ns = parse_time64_nanos(s)?;
                Ok(Val::Time64(
                    match u {
                        TimeUnit::Microsecond => ns / 1_000,
                        _ => ns,
                    },
                    *u,
                ))
            }
            _ => Err(EngineError::Execution("Can't cast value to Time".into())),
        },
        DataType::Duration(u) => match v {
            Val::Duration(d, vu) => {
                let ns = ts_to_nanos_i128(*d, *vu);
                Ok(Val::Duration(rescale_nanos_i128(ns, *u)?, *u))
            }
            _ => Err(EngineError::Execution(
                "Can't cast value to Duration".into(),
            )),
        },
        DataType::Timestamp(u, tz) => match v {
            Val::Timestamp(t, vu, _) => {
                let ns = ts_to_nanos_i128(*t, *vu);
                Ok(Val::Timestamp(rescale_nanos_i128(ns, *u)?, *u, tz.clone()))
            }
            Val::Date32(d) => {
                let dt = date32_to_naive(*d)
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
                    .ok_or_else(|| EngineError::Execution("Can't cast date to Timestamp".into()))?;
                Ok(Val::Timestamp(try_naive_dt_to_ts(dt, *u)?, *u, tz.clone()))
            }
            Val::Str(s) => {
                let (us, _) = parse_timestamp_micros(s)?;
                let out = match u {
                    TimeUnit::Second => us.div_euclid(1_000_000),
                    TimeUnit::Millisecond => us.div_euclid(1_000),
                    TimeUnit::Microsecond => us,
                    TimeUnit::Nanosecond => us
                        .checked_mul(1_000)
                        .ok_or_else(|| EngineError::Execution("timestamp out of range".into()))?,
                };
                Ok(Val::Timestamp(out, *u, tz.clone()))
            }
            _ if v.as_i64().is_some() => Ok(Val::Timestamp(v.as_i64().unwrap(), *u, tz.clone())),
            _ => Err(EngineError::Execution(
                "Can't cast value to Timestamp".into(),
            )),
        },
        _ => Err(EngineError::Execution(format!(
            "Can't cast value to {target}"
        ))),
    }
}

fn cast_to_int(v: &Val, name: &str, min: i128, max: i128) -> Result<i128, EngineError> {
    let n: i128 = match v {
        Val::Bool(b) => i128::from(*b),
        _ if v.as_i128().is_some() => v.as_i128().unwrap(),
        Val::F32(f) => {
            let f = f64::from(*f);
            let trunc = f.trunc();
            if !f.is_finite()
                || trunc < min as f64
                || trunc > max as f64
                || (name == "Int64" && trunc >= 9223372036854775808.0)
                || (name == "UInt64" && trunc >= 18446744073709551616.0)
            {
                return Err(EngineError::Execution(format!(
                    "Can't cast value {f} to {name}: out of range {name}"
                )));
            }
            trunc as i128
        }
        Val::F64(f) => {
            let trunc = f.trunc();
            if !f.is_finite()
                || trunc < min as f64
                || trunc > max as f64
                || (name == "Int64" && trunc >= 9223372036854775808.0)
                || (name == "UInt64" && trunc >= 18446744073709551616.0)
            {
                return Err(EngineError::Execution(format!(
                    "Can't cast value {f} to {name}: out of range {name}"
                )));
            }
            trunc as i128
        }
        Val::Decimal128(d, _, s) => {
            if *s >= 0 {
                let div = decimal_pow10(*s as u32).unwrap_or(i128::MAX);
                *d / div
            } else {
                let mul = decimal_pow10(u32::from(s.unsigned_abs())).ok_or_else(|| {
                    EngineError::Execution(format!(
                        "Can't cast value {} to {name}: out of range {name}",
                        format_decimal(*d, *s)
                    ))
                })?;
                d.checked_mul(mul).ok_or_else(|| {
                    EngineError::Execution(format!(
                        "Can't cast value {} to {name}: out of range {name}",
                        format_decimal(*d, *s)
                    ))
                })?
            }
        }
        Val::Str(s) => s
            .trim()
            .parse::<i128>()
            .map_err(|_| EngineError::Execution(format!("Cannot cast string '{s}' to {name}")))?,
        _ => {
            return Err(EngineError::Execution(format!(
                "Can't cast value to {name}"
            )));
        }
    };
    if n < min || n > max {
        return Err(EngineError::Execution(format!(
            "Can't cast value {n} to {name}: out of range {name}"
        )));
    }
    Ok(n)
}

fn cast_to_f64(v: &Val, name: &str) -> Result<f64, EngineError> {
    match v {
        Val::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        _ if v.as_f64().is_some() => Ok(v.as_f64().unwrap()),
        Val::Str(s) => {
            let t = s.trim();
            match t.to_ascii_lowercase().as_str() {
                "nan" | "+nan" | "-nan" => Ok(f64::NAN),
                "inf" | "+inf" | "infinity" | "+infinity" => Ok(f64::INFINITY),
                "-inf" | "-infinity" => Ok(f64::NEG_INFINITY),
                _ => t.parse::<f64>().map_err(|_| {
                    EngineError::Execution(format!("Cannot cast string '{s}' to {name}"))
                }),
            }
        }
        _ => Err(EngineError::Execution(format!(
            "Can't cast value to {name}"
        ))),
    }
}

fn cast_to_decimal(v: &Val, p: u8, s: i8) -> Result<Val, EngineError> {
    let raw: i128 = match v {
        _ if v.as_i128().is_some() => {
            let n = v.as_i128().unwrap();
            if s >= 0 {
                let mul = decimal_pow10(s as u32).ok_or_else(|| {
                    EngineError::Execution(format!(
                        "Can't cast value {n} to Decimal128({p}, {s}): out of range"
                    ))
                })?;
                n.checked_mul(mul).ok_or_else(|| {
                    EngineError::Execution(format!(
                        "Can't cast value {n} to Decimal128({p}, {s}): out of range"
                    ))
                })?
            } else {
                match decimal_pow10(u32::from(s.unsigned_abs())) {
                    Some(div) => div_round_half_away(n, div),
                    None => 0,
                }
            }
        }
        Val::F32(f) => {
            if !f.is_finite() {
                return Err(EngineError::Execution(format!(
                    "Can't cast value {f} to Decimal128({p}, {s}): out of range"
                )));
            }
            parse_decimal(&f.to_string(), p, s)?
        }
        Val::F64(f) => {
            if !f.is_finite() {
                return Err(EngineError::Execution(format!(
                    "Can't cast value {f} to Decimal128({p}, {s}): out of range"
                )));
            }
            let scaled = if s >= 0 {
                (*f * 10f64.powi(i32::from(s))).round()
            } else {
                (*f / 10f64.powi(i32::from(s.unsigned_abs()))).round()
            };
            if !scaled.is_finite() || scaled.abs() > max_decimal_for_precision(p) as f64 {
                return Err(EngineError::Execution(format!(
                    "Can't cast value {f} to Decimal128({p}, {s}): out of range"
                )));
            }
            scaled as i128
        }
        Val::Decimal128(d, _, vs) => {
            if *vs == s {
                *d
            } else if *vs < s {
                let mul = decimal_pow10(u32::from(s.abs_diff(*vs))).ok_or_else(|| {
                    EngineError::Execution(format!(
                        "Can't cast value to Decimal128({p}, {s}): out of range"
                    ))
                })?;
                d.checked_mul(mul).ok_or_else(|| {
                    EngineError::Execution(format!(
                        "Can't cast value to Decimal128({p}, {s}): out of range"
                    ))
                })?
            } else {
                match decimal_pow10(u32::from(vs.abs_diff(s))) {
                    Some(div) => div_round_half_away(*d, div),
                    None => 0,
                }
            }
        }
        Val::Str(txt) => parse_decimal(txt, p, s)?,
        _ => {
            return Err(EngineError::Execution(format!(
                "Can't cast value to Decimal128({p}, {s})"
            )));
        }
    };
    let checked = check_decimal_precision(raw, p, s)?;
    Ok(Val::Decimal128(checked, p, s))
}

pub fn val_to_string(v: &Val) -> String {
    match v {
        Val::Null => String::new(),
        Val::Bool(b) => b.to_string(),
        Val::I8(n) => n.to_string(),
        Val::I16(n) => n.to_string(),
        Val::I32(n) => n.to_string(),
        Val::I64(n) => n.to_string(),
        Val::U8(n) => n.to_string(),
        Val::U16(n) => n.to_string(),
        Val::U32(n) => n.to_string(),
        Val::U64(n) => n.to_string(),
        Val::F32(f) => crate::render::float_text(f64::from(*f)),
        Val::F64(f) => crate::render::float_text(*f),
        Val::Decimal128(d, _, s) => format_decimal(*d, *s),
        Val::Str(s) => s.clone(),
        Val::Bin(b) => b.iter().map(|x| format!("{x:02x}")).collect(),
        Val::Date32(d) => format_date32(*d),
        Val::Date64(ms) => format_date32((*ms / 86_400_000) as i32),
        Val::Timestamp(t, u, tz) => ts_to_naive_dt(*t, *u)
            .map(|dt| {
                if tz.is_some() {
                    dt.format("%Y-%m-%dT%H:%M:%S%.fZ").to_string()
                } else {
                    dt.format("%Y-%m-%dT%H:%M:%S%.f").to_string()
                }
            })
            .unwrap_or_else(|| t.to_string()),
        other => format!("{other:?}"),
    }
}

/// Checks whether a DataType is sortable under the plugin's deterministic ordering rule.
pub fn sortable(t: &DataType) -> bool {
    use DataType::*;
    matches!(
        t,
        Boolean
            | Int8
            | Int16
            | Int32
            | Int64
            | UInt8
            | UInt16
            | UInt32
            | UInt64
            | Float32
            | Float64
            | Utf8
            | LargeUtf8
            | Utf8View
            | Binary
            | LargeBinary
            | BinaryView
            | Date32
            | Date64
            | Time32(_)
            | Time64(_)
            | Timestamp(..)
            | Duration(_)
            | Decimal128(..)
            | Decimal256(..)
    )
}
