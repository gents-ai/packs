//! Window function evaluation: `row_number`, `rank`, `dense_rank`, `percent_rank`,
//! `cume_dist`, `ntile`, `lag`, `lead`, `first_value`, `last_value`, `nth_value`,
//! and aggregate window functions (including checked integer `SUM`) over
//! `PARTITION BY` / `ORDER BY` and `ROWS` / `RANGE` frames.
use std::collections::HashMap;
use std::sync::Arc;

use arrow_array::{ArrayRef, RecordBatch, RecordBatchOptions};
use arrow_schema::{DataType, SchemaRef};

use crate::engine::EngineError;
use crate::sql::agg::{Accumulator, infer_agg_type, is_agg_name};
use crate::sql::expr::{EvalCtx, eval_column};
use crate::sql::memory::{MemoryPool, Reservation};
use crate::sql::value::{
    KeyVal, Val, array_get, batch_slice_bytes, cmp_sort, val_total_eq, vals_to_array,
};
use crate::sql::{AggSpec, FrameBound, FrameUnits, WindowFrame, WindowSpec};

/// Validates that a window frame's start and end bounds are legal in SQL.
pub fn validate_frame(frame: WindowFrame) -> Result<(), EngineError> {
    if matches!(frame.start, FrameBound::UnboundedFollowing) {
        return Err(EngineError::Plan(
            "window frame start cannot be UNBOUNDED FOLLOWING".into(),
        ));
    }
    if matches!(frame.end, FrameBound::UnboundedPreceding) {
        return Err(EngineError::Plan(
            "window frame end cannot be UNBOUNDED PRECEDING".into(),
        ));
    }
    let bad = match (frame.start, frame.end) {
        (FrameBound::CurrentRow, FrameBound::Preceding(_)) => true,
        (FrameBound::Following(_), FrameBound::Preceding(_) | FrameBound::CurrentRow) => true,
        (FrameBound::Preceding(a), FrameBound::Preceding(b)) => a < b,
        (FrameBound::Following(a), FrameBound::Following(b)) => a > b,
        _ => false,
    };
    if bad {
        return Err(EngineError::Plan(
            "window frame start cannot be after window frame end".into(),
        ));
    }
    Ok(())
}

/// Infers the Arrow return type of a window function, validating arity.
pub fn infer_window_type(name: &str, arg_types: &[DataType]) -> Result<DataType, EngineError> {
    let n = arg_types.len();
    let expect = |min: usize, max: usize| {
        if n < min || n > max {
            let want = if min == max {
                format!("{min}")
            } else {
                format!("{min}..={max}")
            };
            Err(EngineError::Plan(format!(
                "window function '{name}' expects {want} argument(s), got {n}"
            )))
        } else {
            Ok(())
        }
    };
    match name {
        "row_number" | "rank" | "dense_rank" => {
            expect(0, 0)?;
            Ok(DataType::UInt64)
        }
        "ntile" => {
            expect(1, 1)?;
            Ok(DataType::UInt64)
        }
        "percent_rank" | "cume_dist" => {
            expect(0, 0)?;
            Ok(DataType::Float64)
        }
        "lag" | "lead" => {
            expect(1, 3)?;
            Ok(arg_types[0].clone())
        }
        "first_value" | "last_value" => {
            expect(1, 1)?;
            Ok(arg_types[0].clone())
        }
        "nth_value" => {
            expect(2, 2)?;
            Ok(arg_types[0].clone())
        }
        other if is_agg_name(other) => infer_agg_type(other, arg_types),
        other => Err(EngineError::Plan(format!(
            "unknown window function '{other}'"
        ))),
    }
}

/// Evaluates all `windows` over the full materialized input batches and returns one output batch.
pub fn eval_windows(
    batches: Vec<RecordBatch>,
    windows: &[WindowSpec],
    out_schema: SchemaRef,
    ctx: &EvalCtx,
    pool: &Arc<MemoryPool>,
) -> Result<Vec<RecordBatch>, EngineError> {
    if batches.is_empty() {
        return Ok(Vec::new());
    }
    let in_schema = batches[0].schema();
    let mut res = Reservation::new(Arc::clone(pool));
    let batch = if batches.len() == 1 {
        batches.into_iter().next().unwrap()
    } else {
        let est: usize = batches.iter().map(batch_slice_bytes).sum();
        res.grow(est)?;
        arrow_select::concat::concat_batches(&in_schema, &batches)?
    };
    let n = batch.num_rows();
    if n == 0 {
        return Ok(Vec::new());
    }

    let mut out_cols: Vec<ArrayRef> = batch.columns().to_vec();
    for spec in windows {
        let col = eval_one_window(&batch, spec, ctx, &mut res)?;
        out_cols.push(col);
    }
    let out_batch = RecordBatch::try_new_with_options(
        out_schema,
        out_cols,
        &RecordBatchOptions::new().with_row_count(Some(n)),
    )?;
    Ok(vec![out_batch])
}

fn eval_one_window(
    batch: &RecordBatch,
    spec: &WindowSpec,
    ctx: &EvalCtx,
    res: &mut Reservation,
) -> Result<ArrayRef, EngineError> {
    validate_frame(spec.frame)?;
    let n = batch.num_rows();
    let part_cols: Vec<ArrayRef> = spec
        .partition_by
        .iter()
        .map(|e| eval_column(e, batch, ctx)?.into_array(n))
        .collect::<Result<_, _>>()?;
    let order_cols: Vec<ArrayRef> = spec
        .order_by
        .iter()
        .map(|k| eval_column(&k.expr, batch, ctx)?.into_array(n))
        .collect::<Result<_, _>>()?;
    let arg_cols: Vec<ArrayRef> = spec
        .args
        .iter()
        .map(|e| eval_column(e, batch, ctx)?.into_array(n))
        .collect::<Result<_, _>>()?;
    let filter_col: Option<ArrayRef> = spec
        .filter
        .as_ref()
        .map(|e| eval_column(e, batch, ctx)?.into_array(n))
        .transpose()?;

    // Group row indices by partition key, preserving first-seen order.
    let mut part_map: HashMap<Vec<KeyVal>, usize> = HashMap::new();
    let mut partitions: Vec<Vec<usize>> = Vec::new();
    for row in 0..n {
        let key: Vec<KeyVal> = part_cols
            .iter()
            .map(|c| KeyVal(array_get(c.as_ref(), row)))
            .collect();
        if let Some(&pid) = part_map.get(&key) {
            partitions[pid].push(row);
        } else {
            let pid = partitions.len();
            res.grow(key.len() * 32 + 32)?;
            part_map.insert(key, pid);
            partitions.push(vec![row]);
        }
    }

    let mut results = vec![Val::Null; n];
    res.grow(n.saturating_mul(std::mem::size_of::<Val>()))?;

    for mut rows in partitions {
        if !spec.order_by.is_empty() {
            rows.sort_by(|&a, &b| {
                for (col, key) in order_cols.iter().zip(&spec.order_by) {
                    let va = array_get(col.as_ref(), a);
                    let vb = array_get(col.as_ref(), b);
                    let o = cmp_sort(&va, &vb, key.desc, key.nulls_first);
                    if o.is_ne() {
                        return o;
                    }
                }
                std::cmp::Ordering::Equal
            });
        }
        let m = rows.len();
        match spec.func_name.as_str() {
            "row_number" => {
                for (pos, &row) in rows.iter().enumerate() {
                    results[row] = Val::U64((pos + 1) as u64);
                }
            }
            "rank" => {
                let mut rank = 1u64;
                for pos in 0..m {
                    if pos > 0 && !order_peers(&order_cols, rows[pos - 1], rows[pos]) {
                        rank = (pos + 1) as u64;
                    }
                    results[rows[pos]] = Val::U64(rank);
                }
            }
            "dense_rank" => {
                let mut rank = 1u64;
                for pos in 0..m {
                    if pos > 0 && !order_peers(&order_cols, rows[pos - 1], rows[pos]) {
                        rank += 1;
                    }
                    results[rows[pos]] = Val::U64(rank);
                }
            }
            "percent_rank" => {
                let mut rank = 1u64;
                for pos in 0..m {
                    if pos > 0 && !order_peers(&order_cols, rows[pos - 1], rows[pos]) {
                        rank = (pos + 1) as u64;
                    }
                    let pr = if m <= 1 {
                        0.0
                    } else {
                        (rank - 1) as f64 / (m - 1) as f64
                    };
                    results[rows[pos]] = Val::F64(pr);
                }
            }
            "cume_dist" => {
                let mut pos = 0;
                while pos < m {
                    let mut end = pos + 1;
                    while end < m && order_peers(&order_cols, rows[pos], rows[end]) {
                        end += 1;
                    }
                    let cd = (end as f64) / (m as f64);
                    for &r in &rows[pos..end] {
                        results[r] = Val::F64(cd);
                    }
                    pos = end;
                }
            }
            "ntile" => {
                let raw = arg_cols
                    .first()
                    .ok_or_else(|| EngineError::Execution("ntile expects 1 argument".into()))
                    .map(|c| array_get(c.as_ref(), rows[0]))?;
                if raw.is_null() {
                    for &row in &rows {
                        results[row] = Val::Null;
                    }
                } else {
                    let buckets_i = raw.as_i128().ok_or_else(|| {
                        EngineError::Execution("ntile expects a positive integer".into())
                    })?;
                    if buckets_i <= 0 {
                        return Err(EngineError::Execution(
                            "argument of ntile must be greater than zero".into(),
                        ));
                    }
                    let buckets = buckets_i as u128;
                    let mu = m as u128;
                    for (pos, &row) in rows.iter().enumerate() {
                        let pu = pos as u128;
                        let bucket = if buckets >= mu {
                            pu + 1
                        } else {
                            let base = mu / buckets;
                            let rem = mu % buckets;
                            let split = rem * (base + 1);
                            if pu < split {
                                pu / (base + 1) + 1
                            } else {
                                rem + (pu - split) / base + 1
                            }
                        };
                        results[row] = Val::U64(bucket.min(u64::MAX as u128) as u64);
                    }
                }
            }
            "lag" | "lead" => {
                let val_col = arg_cols.first().ok_or_else(|| {
                    EngineError::Execution(format!(
                        "{} expects at least 1 argument",
                        spec.func_name
                    ))
                })?;
                let is_lead = spec.func_name == "lead";
                for (pos, &row) in rows.iter().enumerate() {
                    let offset: i128 = match arg_cols.get(1) {
                        None => 1,
                        Some(c) => {
                            let v = array_get(c.as_ref(), row);
                            if v.is_null() {
                                results[row] = Val::Null;
                                continue;
                            }
                            v.as_i128().ok_or_else(|| {
                                EngineError::Execution(format!(
                                    "{} offset must be an integer",
                                    spec.func_name
                                ))
                            })?
                        }
                    };
                    let target = if is_lead {
                        (pos as i128).saturating_add(offset)
                    } else {
                        (pos as i128).saturating_sub(offset)
                    };
                    let val = if target >= 0 && target < m as i128 {
                        array_get(val_col.as_ref(), rows[target as usize])
                    } else if let Some(def) = arg_cols.get(2) {
                        array_get(def.as_ref(), row)
                    } else {
                        Val::Null
                    };
                    results[row] = val;
                }
            }
            "first_value" | "last_value" | "nth_value" => {
                let val_col = arg_cols.first().ok_or_else(|| {
                    EngineError::Execution(format!("{} expects an argument", spec.func_name))
                })?;
                for (pos, &row) in rows.iter().enumerate() {
                    let (lo, hi) = frame_bounds(spec, &rows, &order_cols, pos);
                    if lo >= hi {
                        results[row] = Val::Null;
                    } else {
                        let pick = match spec.func_name.as_str() {
                            "first_value" => Some(lo),
                            "last_value" => Some(hi - 1),
                            "nth_value" => {
                                let k_col = arg_cols.get(1).ok_or_else(|| {
                                    EngineError::Execution("nth_value expects 2 arguments".into())
                                })?;
                                let kv = array_get(k_col.as_ref(), row);
                                if kv.is_null() {
                                    None
                                } else {
                                    let k = kv.as_i128().ok_or_else(|| {
                                        EngineError::Execution(
                                            "nth_value expects a positive integer".into(),
                                        )
                                    })?;
                                    if k <= 0 {
                                        return Err(EngineError::Execution(
                                            "argument of nth_value must be greater than zero"
                                                .into(),
                                        ));
                                    }
                                    let idx = (lo as i128).saturating_add(k - 1);
                                    if idx < hi as i128 {
                                        Some(idx as usize)
                                    } else {
                                        None
                                    }
                                }
                            }
                            _ => None,
                        };
                        results[row] = pick
                            .map(|idx| array_get(val_col.as_ref(), rows[idx]))
                            .unwrap_or(Val::Null);
                    }
                }
            }
            other if is_agg_name(other) => {
                let agg_spec = AggSpec {
                    name: spec.func_name.clone(),
                    args: spec.args.clone(),
                    distinct: false,
                    filter: None,
                    order_by: Vec::new(),
                    return_type: spec.return_type.clone(),
                };
                // Fast path 1: whole-partition frame (UNBOUNDED PRECEDING .. UNBOUNDED FOLLOWING),
                // or RANGE .. CURRENT ROW when ORDER BY is empty (all rows are peers).
                let whole_partition = (spec.frame.start == FrameBound::UnboundedPreceding
                    && spec.frame.end == FrameBound::UnboundedFollowing)
                    || (spec.frame.units == FrameUnits::Range
                        && order_cols.is_empty()
                        && matches!(
                            spec.frame.start,
                            FrameBound::UnboundedPreceding | FrameBound::CurrentRow
                        )
                        && matches!(
                            spec.frame.end,
                            FrameBound::CurrentRow | FrameBound::UnboundedFollowing
                        ));
                if whole_partition {
                    let mut acc = Accumulator::new(&agg_spec);
                    for &r in &rows {
                        if filter_passes(&filter_col, r) {
                            let rargs: Vec<Val> =
                                arg_cols.iter().map(|c| array_get(c.as_ref(), r)).collect();
                            let added = acc.update(&rargs, Vec::new())?;
                            res.grow(added)?;
                        }
                    }
                    let val = acc.finalize()?;
                    let per_row = extra_val_bytes(&val);
                    if per_row > 0 {
                        res.grow(per_row.saturating_mul(rows.len()))?;
                    }
                    for &r in &rows {
                        results[r] = val.clone();
                    }
                } else if spec.frame.start == FrameBound::UnboundedPreceding
                    && spec.frame.end == FrameBound::CurrentRow
                    && Accumulator::new(&agg_spec).supports_incremental_peek()
                {
                    // Fast path 2: O(n) running accumulation for UNBOUNDED PRECEDING .. CURRENT ROW.
                    let mut acc = Accumulator::new(&agg_spec);
                    if spec.frame.units == FrameUnits::Range && !order_cols.is_empty() {
                        let mut pos = 0;
                        while pos < m {
                            let mut end = pos + 1;
                            while end < m && order_peers(&order_cols, rows[pos], rows[end]) {
                                end += 1;
                            }
                            for &r in &rows[pos..end] {
                                if filter_passes(&filter_col, r) {
                                    let rargs: Vec<Val> =
                                        arg_cols.iter().map(|c| array_get(c.as_ref(), r)).collect();
                                    let added = acc.update(&rargs, Vec::new())?;
                                    res.grow(added)?;
                                }
                            }
                            let val = acc.peek()?;
                            for &r in &rows[pos..end] {
                                results[r] = val.clone();
                            }
                            pos = end;
                        }
                    } else {
                        for &row in &rows {
                            if filter_passes(&filter_col, row) {
                                let rargs: Vec<Val> = arg_cols
                                    .iter()
                                    .map(|c| array_get(c.as_ref(), row))
                                    .collect();
                                let added = acc.update(&rargs, Vec::new())?;
                                res.grow(added)?;
                            }
                            results[row] = acc.peek()?;
                        }
                    }
                } else {
                    for (pos, &row) in rows.iter().enumerate() {
                        let (lo, hi) = frame_bounds(spec, &rows, &order_cols, pos);
                        let mut acc = Accumulator::new(&agg_spec);
                        for &r in &rows[lo..hi] {
                            if filter_passes(&filter_col, r) {
                                let rargs: Vec<Val> =
                                    arg_cols.iter().map(|c| array_get(c.as_ref(), r)).collect();
                                let added = acc.update(&rargs, Vec::new())?;
                                res.grow(added)?;
                            }
                        }
                        let val = acc.finalize()?;
                        res.grow(extra_val_bytes(&val))?;
                        results[row] = val;
                    }
                }
            }
            other => {
                return Err(EngineError::Execution(format!(
                    "unsupported window function '{other}'"
                )));
            }
        }
    }

    vals_to_array(&results, &spec.return_type)
}

fn extra_val_bytes(v: &Val) -> usize {
    v.approx_bytes().saturating_sub(std::mem::size_of::<Val>())
}

fn filter_passes(filter_col: &Option<ArrayRef>, row: usize) -> bool {
    match filter_col {
        None => true,
        Some(c) => array_get(c.as_ref(), row).as_bool() == Some(true),
    }
}

fn order_peers(order_cols: &[ArrayRef], a: usize, b: usize) -> bool {
    order_cols
        .iter()
        .all(|c| val_total_eq(&array_get(c.as_ref(), a), &array_get(c.as_ref(), b)))
}

fn bound_offset(k: u64) -> usize {
    usize::try_from(k).unwrap_or(usize::MAX)
}

fn frame_bounds(
    spec: &WindowSpec,
    rows: &[usize],
    order_cols: &[ArrayRef],
    pos: usize,
) -> (usize, usize) {
    let m = rows.len();
    let lo = match spec.frame.start {
        FrameBound::UnboundedPreceding => 0,
        FrameBound::Preceding(k) => pos.saturating_sub(bound_offset(k)),
        FrameBound::CurrentRow => {
            if spec.frame.units == FrameUnits::Range {
                if order_cols.is_empty() {
                    0
                } else {
                    let mut i = pos;
                    while i > 0 && order_peers(order_cols, rows[i - 1], rows[pos]) {
                        i -= 1;
                    }
                    i
                }
            } else {
                pos
            }
        }
        FrameBound::Following(k) => pos.saturating_add(bound_offset(k)).min(m),
        FrameBound::UnboundedFollowing => m,
    };
    let hi = match spec.frame.end {
        FrameBound::UnboundedPreceding => 0,
        FrameBound::Preceding(k) => pos.saturating_add(1).saturating_sub(bound_offset(k)),
        FrameBound::CurrentRow => {
            if spec.frame.units == FrameUnits::Range {
                if order_cols.is_empty() {
                    m
                } else {
                    let mut i = pos + 1;
                    while i < m && order_peers(order_cols, rows[pos], rows[i]) {
                        i += 1;
                    }
                    i
                }
            } else {
                pos + 1
            }
        }
        FrameBound::Following(k) => pos.saturating_add(1).saturating_add(bound_offset(k)).min(m),
        FrameBound::UnboundedFollowing => m,
    };
    let lo = lo.min(m);
    let hi = hi.min(m).max(lo);
    (lo, hi)
}
