//! Synchronous pull-iterator query executor with explicit operator memory accounting
//! and `EXPLAIN` / `EXPLAIN ANALYZE` metric reporting.
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use arrow_array::{
    Array, ArrayRef, BooleanArray, RecordBatch, RecordBatchOptions, StringArray, UInt32Array,
};
use arrow_schema::SchemaRef;
use serde_json::json;

use crate::catalog::Catalog;
use crate::engine::{BatchIter, EngineError};
use crate::sql::agg::Accumulator;
use crate::sql::expr::{EvalCtx, eval_column};
use crate::sql::memory::{MemoryPool, Reservation};
use crate::sql::value::{
    ColumnVal, KeyVal, Val, array_get, batch_slice_bytes, cmp_sort, scalar_to_array_checked,
    vals_to_array,
};
use crate::sql::{
    AggSpec, BoundExpr, ExplainFormat, JoinKind, Plan, SetOpKind, SortKey, explain_schema,
};
use crate::table::BATCH_ROWS;

/// Starts executing `plan` as a synchronous [`BatchIter`] bounded by `pool`.
pub fn execute_plan(
    _catalog: &Arc<Catalog>,
    plan: Plan,
    pool: Arc<MemoryPool>,
) -> Result<BatchIter, EngineError> {
    let ctx = EvalCtx::new(pool);
    execute_plan_with_ctx(plan, ctx)
}

/// Executes `plan` sharing an existing query [`EvalCtx`] (stable `now()`, regex & subquery caches).
pub fn execute_plan_with_ctx(plan: Plan, ctx: EvalCtx) -> Result<BatchIter, EngineError> {
    let pool = Arc::clone(&ctx.pool);
    match plan {
        Plan::Scan {
            source,
            projection,
            schema,
            ..
        } => {
            let batches = source.scan(projection.as_deref());
            let iter = batches.map(|r| r.map_err(EngineError::Scan));
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
        Plan::Empty { rows, schema } => {
            if rows == 0 {
                return Ok(BatchIter::new(schema, Box::new(std::iter::empty())));
            }
            let batch = RecordBatch::try_new_with_options(
                Arc::clone(&schema),
                Vec::new(),
                &RecordBatchOptions::new().with_row_count(Some(rows)),
            )?;
            Ok(BatchIter::new(schema, Box::new(std::iter::once(Ok(batch)))))
        }
        Plan::Values { rows, schema } => {
            let out_schema = Arc::clone(&schema);
            let iter = LazyIter::new(move || {
                let batch = eval_values(&rows, &out_schema, &ctx)?;
                let mut res = Reservation::new(Arc::clone(&ctx.pool));
                res.grow(batch_slice_bytes(&batch))?;
                Ok((vec![batch], res))
            });
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
        Plan::Filter { input, predicate } => {
            let child = execute_plan_with_ctx(*input, ctx.clone())?;
            let schema = child.schema();
            let iter = FilterIter {
                child,
                predicate,
                ctx,
            };
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
        Plan::Project {
            input,
            exprs,
            schema,
        } => {
            let child = execute_plan_with_ctx(*input, ctx.clone())?;
            let iter = ProjectIter {
                child,
                exprs,
                schema: Arc::clone(&schema),
                ctx,
            };
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
        Plan::Unnest {
            input,
            unnest_cols,
            schema,
        } => {
            let child = execute_plan_with_ctx(*input, ctx.clone())?;
            let iter = UnnestIter {
                child,
                unnest_cols,
                schema: Arc::clone(&schema),
                pending: VecDeque::new(),
                pool,
            };
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
        Plan::Limit {
            input,
            offset,
            limit,
        } => {
            let child = execute_plan_with_ctx(*input, ctx)?;
            let schema = child.schema();
            let iter = LimitIter {
                child,
                skip: offset,
                remaining: limit,
            };
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
        Plan::Sort { input, keys } => {
            let child = execute_plan_with_ctx(*input, ctx.clone())?;
            let schema = child.schema();
            let iter = LazyIter::new(move || exec_sort(child, &keys, &ctx, &pool));
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
        Plan::Distinct { input } => {
            let child = execute_plan_with_ctx(*input, ctx)?;
            let schema = child.schema();
            let iter = DistinctIter {
                child,
                seen: HashSet::new(),
                res: Reservation::new(pool),
            };
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
        Plan::Aggregate {
            input,
            group_by,
            aggs,
            schema,
        } => {
            let child = execute_plan_with_ctx(*input, ctx.clone())?;
            let out_schema = Arc::clone(&schema);
            let iter = LazyIter::new(move || {
                exec_aggregate(child, &group_by, &aggs, &out_schema, &ctx, &pool)
            });
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
        Plan::Window {
            input,
            windows,
            schema,
        } => {
            let child = execute_plan_with_ctx(*input, ctx.clone())?;
            let out_schema = Arc::clone(&schema);
            let iter = LazyIter::new(move || {
                let (batches, mut res) = collect_batches(child, &pool)?;
                let out =
                    crate::sql::window::eval_windows(batches, &windows, out_schema, &ctx, &pool)?;
                let out_bytes: usize = out.iter().map(batch_slice_bytes).sum();
                res.grow(out_bytes)?;
                Ok((out, res))
            });
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
        Plan::Join {
            left,
            right,
            kind,
            on,
            filter,
            schema,
        } => {
            let l_iter = execute_plan_with_ctx(*left, ctx.clone())?;
            let r_iter = execute_plan_with_ctx(*right, ctx.clone())?;
            let out_schema = Arc::clone(&schema);
            let iter = LazyIter::new(move || {
                exec_join(
                    l_iter,
                    r_iter,
                    kind,
                    &on,
                    filter.as_ref(),
                    &out_schema,
                    &ctx,
                    &pool,
                )
            });
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
        Plan::SetOp {
            kind,
            inputs,
            schema,
        } => {
            if kind == SetOpKind::UnionAll {
                let iter = ChainIter {
                    ctx,
                    plans: inputs.into_iter(),
                    current: None,
                };
                return Ok(BatchIter::new(schema, Box::new(iter)));
            }
            let out_schema = Arc::clone(&schema);
            let iter = LazyIter::new(move || exec_set_op(kind, inputs, &out_schema, &ctx, &pool));
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
        Plan::Explain {
            input,
            analyze,
            verbose,
            format,
        } => {
            let schema = explain_schema();
            let iter = LazyIter::new(move || {
                let batch = exec_explain(*input, analyze, verbose, format, &ctx)?;
                let res = Reservation::new(Arc::clone(&ctx.pool));
                Ok((vec![batch], res))
            });
            Ok(BatchIter::new(schema, Box::new(iter)))
        }
    }
}

/// Defers a materializing operator until the first `.next()` call, keeping its
/// [`Reservation`] alive while buffered batches remain unconsumed.
struct LazyIter<F> {
    init: Option<F>,
    batches: std::vec::IntoIter<RecordBatch>,
    _res: Option<Reservation>,
    failed: bool,
}

impl<F> LazyIter<F>
where
    F: FnOnce() -> Result<(Vec<RecordBatch>, Reservation), EngineError>,
{
    fn new(init: F) -> Self {
        Self {
            init: Some(init),
            batches: Vec::new().into_iter(),
            _res: None,
            failed: false,
        }
    }
}

impl<F> Iterator for LazyIter<F>
where
    F: FnOnce() -> Result<(Vec<RecordBatch>, Reservation), EngineError>,
{
    type Item = Result<RecordBatch, EngineError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        if let Some(f) = self.init.take() {
            match f() {
                Ok((bs, res)) => {
                    self.batches = bs.into_iter();
                    self._res = Some(res);
                }
                Err(e) => {
                    self.failed = true;
                    return Some(Err(e));
                }
            }
        }
        match self.batches.next() {
            Some(b) => Some(Ok(b)),
            None => {
                self._res = None;
                None
            }
        }
    }
}

fn column_to_array_checked(
    col: ColumnVal,
    n: usize,
    pool: &Arc<MemoryPool>,
) -> Result<ArrayRef, EngineError> {
    match col {
        ColumnVal::Array(a) => Ok(a),
        ColumnVal::Scalar(v, dt) => scalar_to_array_checked(&v, &dt, n, pool),
    }
}

fn eval_values(
    rows: &[Vec<BoundExpr>],
    schema: &SchemaRef,
    ctx: &EvalCtx,
) -> Result<RecordBatch, EngineError> {
    let empty = RecordBatch::try_new_with_options(
        Arc::new(arrow_schema::Schema::empty()),
        Vec::new(),
        &RecordBatchOptions::new().with_row_count(Some(1)),
    )?;
    let width = schema.fields().len();
    let mut cols: Vec<Vec<Val>> = (0..width).map(|_| Vec::with_capacity(rows.len())).collect();
    for row in rows {
        for (c, expr) in row.iter().enumerate() {
            let cv = eval_column(expr, &empty, ctx)?;
            cols[c].push(cv.get(0));
        }
    }
    let arrays: Vec<ArrayRef> = cols
        .iter()
        .zip(schema.fields())
        .map(|(col, f)| vals_to_array(col, f.data_type()))
        .collect::<Result<_, _>>()?;
    Ok(RecordBatch::try_new_with_options(
        Arc::clone(schema),
        arrays,
        &RecordBatchOptions::new().with_row_count(Some(rows.len())),
    )?)
}

struct FilterIter {
    child: BatchIter,
    predicate: BoundExpr,
    ctx: EvalCtx,
}

impl Iterator for FilterIter {
    type Item = Result<RecordBatch, EngineError>;

    fn next(&mut self) -> Option<Self::Item> {
        for next in &mut self.child {
            let batch = match next {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            if batch.num_rows() == 0 {
                continue;
            }
            let mask_col = match eval_column(&self.predicate, &batch, &self.ctx) {
                Ok(c) => c,
                Err(e) => return Some(Err(e)),
            };
            match mask_col {
                ColumnVal::Scalar(v, _) => {
                    if v.as_bool() == Some(true) {
                        return Some(Ok(batch));
                    }
                    continue;
                }
                ColumnVal::Array(arr) => {
                    let bool_arr = array_to_bool_mask(arr.as_ref());
                    match arrow_select::filter::filter_record_batch(&batch, &bool_arr) {
                        Ok(filtered) if filtered.num_rows() > 0 => return Some(Ok(filtered)),
                        Ok(_) => continue,
                        Err(e) => return Some(Err(EngineError::Arrow(e))),
                    }
                }
            }
        }
        None
    }
}

fn array_to_bool_mask(arr: &dyn Array) -> BooleanArray {
    if let Some(b) = arr.as_any().downcast_ref::<BooleanArray>() {
        b.clone()
    } else {
        let vals: Vec<Option<bool>> = (0..arr.len())
            .map(|i| array_get(arr, i).as_bool())
            .collect();
        BooleanArray::from(vals)
    }
}

struct ProjectIter {
    child: BatchIter,
    exprs: Vec<BoundExpr>,
    schema: SchemaRef,
    ctx: EvalCtx,
}

impl Iterator for ProjectIter {
    type Item = Result<RecordBatch, EngineError>;

    fn next(&mut self) -> Option<Self::Item> {
        let batch = match self.child.next()? {
            Ok(b) => b,
            Err(e) => return Some(Err(e)),
        };
        let n = batch.num_rows();
        let mut cols = Vec::with_capacity(self.exprs.len());
        for expr in &self.exprs {
            match eval_column(expr, &batch, &self.ctx)
                .and_then(|c| column_to_array_checked(c, n, &self.ctx.pool))
            {
                Ok(a) => cols.push(a),
                Err(e) => return Some(Err(e)),
            }
        }
        Some(
            RecordBatch::try_new_with_options(
                Arc::clone(&self.schema),
                cols,
                &RecordBatchOptions::new().with_row_count(Some(n)),
            )
            .map_err(EngineError::Arrow),
        )
    }
}

struct UnnestIter {
    child: BatchIter,
    unnest_cols: Vec<usize>,
    schema: SchemaRef,
    pending: VecDeque<RecordBatch>,
    pool: Arc<MemoryPool>,
}

impl Iterator for UnnestIter {
    type Item = Result<RecordBatch, EngineError>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(b) = self.pending.pop_front() {
            return Some(Ok(b));
        }
        for next in &mut self.child {
            let batch = match next {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            if batch.num_rows() == 0 {
                continue;
            }
            // Fast path: single-column unnest (e.g. `SELECT unnest(range(0, 30000)) AS v`)
            if batch.num_columns() == 1 && self.unnest_cols == [0] {
                let col = batch.column(0);
                for r in 0..batch.num_rows() {
                    if let Val::List(arr) = array_get(col.as_ref(), r) {
                        let total = arr.len();
                        let mut off = 0;
                        while off < total {
                            let len = BATCH_ROWS.min(total - off);
                            let slice = arr.slice(off, len);
                            match RecordBatch::try_new(Arc::clone(&self.schema), vec![slice]) {
                                Ok(b) => self.pending.push_back(b),
                                Err(e) => return Some(Err(EngineError::Arrow(e))),
                            }
                            off += len;
                        }
                    }
                }
                if let Some(b) = self.pending.pop_front() {
                    return Some(Ok(b));
                }
                continue;
            }
            // General multi-column unnest, chunked at BATCH_ROWS with memory accounting.
            let width = batch.num_columns();
            let mut res = Reservation::new(Arc::clone(&self.pool));
            let mut out_cols: Vec<Vec<Val>> = (0..width).map(|_| Vec::new()).collect();
            let mut buffered_rows = 0usize;

            let flush = |cols: &mut Vec<Vec<Val>>,
                         pending: &mut VecDeque<RecordBatch>,
                         schema: &SchemaRef|
             -> Result<(), EngineError> {
                let total = cols.first().map_or(0, Vec::len);
                if total == 0 {
                    return Ok(());
                }
                let arrays: Vec<ArrayRef> = cols
                    .iter()
                    .zip(schema.fields())
                    .map(|(vals, f)| vals_to_array(vals, f.data_type()))
                    .collect::<Result<_, _>>()?;
                let b = RecordBatch::try_new_with_options(
                    Arc::clone(schema),
                    arrays,
                    &RecordBatchOptions::new().with_row_count(Some(total)),
                )?;
                pending.push_back(b);
                for c in cols.iter_mut() {
                    c.clear();
                }
                Ok(())
            };

            for r in 0..batch.num_rows() {
                let row_vals: Vec<Val> = (0..width)
                    .map(|c| array_get(batch.column(c).as_ref(), r))
                    .collect();
                let max_len = self
                    .unnest_cols
                    .iter()
                    .map(|&c| match &row_vals[c] {
                        Val::List(a) => a.len(),
                        _ => 0,
                    })
                    .max()
                    .unwrap_or(0);
                for k in 0..max_len {
                    let mut row_bytes = 0usize;
                    for (c, out_col) in out_cols.iter_mut().enumerate().take(width) {
                        let cell = if self.unnest_cols.contains(&c) {
                            match &row_vals[c] {
                                Val::List(a) if k < a.len() => array_get(a.as_ref(), k),
                                _ => Val::Null,
                            }
                        } else {
                            row_vals[c].clone()
                        };
                        row_bytes = row_bytes.saturating_add(cell.approx_bytes());
                        out_col.push(cell);
                    }
                    if let Err(e) = res.grow(row_bytes) {
                        return Some(Err(e));
                    }
                    buffered_rows += 1;
                    if buffered_rows >= BATCH_ROWS {
                        if let Err(e) = flush(&mut out_cols, &mut self.pending, &self.schema) {
                            return Some(Err(e));
                        }
                        buffered_rows = 0;
                    }
                }
            }
            if let Err(e) = flush(&mut out_cols, &mut self.pending, &self.schema) {
                return Some(Err(e));
            }
            if let Some(b) = self.pending.pop_front() {
                return Some(Ok(b));
            }
        }
        None
    }
}

struct LimitIter {
    child: BatchIter,
    skip: usize,
    remaining: Option<usize>,
}

impl Iterator for LimitIter {
    type Item = Result<RecordBatch, EngineError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == Some(0) {
            return None;
        }
        for next in &mut self.child {
            let batch = match next {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            let n = batch.num_rows();
            if n == 0 {
                continue;
            }
            if self.skip >= n {
                self.skip -= n;
                continue;
            }
            let start = self.skip;
            self.skip = 0;
            let avail = n - start;
            let take = match self.remaining {
                Some(rem) => {
                    let t = avail.min(rem);
                    self.remaining = Some(rem - t);
                    t
                }
                None => avail,
            };
            if take == 0 {
                return None;
            }
            let sliced = if start == 0 && take == n {
                batch
            } else {
                batch.slice(start, take)
            };
            return Some(Ok(sliced));
        }
        None
    }
}

struct DistinctIter {
    child: BatchIter,
    seen: HashSet<Vec<KeyVal>>,
    res: Reservation,
}

impl Iterator for DistinctIter {
    type Item = Result<RecordBatch, EngineError>;

    fn next(&mut self) -> Option<Self::Item> {
        for next in &mut self.child {
            let batch = match next {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            let n = batch.num_rows();
            if n == 0 {
                continue;
            }
            let mut keep = Vec::with_capacity(n);
            let mut any = false;
            for r in 0..n {
                let key: Vec<KeyVal> = batch
                    .columns()
                    .iter()
                    .map(|c| KeyVal(array_get(c.as_ref(), r)))
                    .collect();
                let bytes: usize = key.iter().map(|k| k.0.approx_bytes()).sum::<usize>() + 32;
                if self.seen.insert(key) {
                    if let Err(e) = self.res.grow(bytes) {
                        return Some(Err(e));
                    }
                    keep.push(true);
                    any = true;
                } else {
                    keep.push(false);
                }
            }
            if !any {
                continue;
            }
            let mask = BooleanArray::from(keep);
            match arrow_select::filter::filter_record_batch(&batch, &mask) {
                Ok(b) => return Some(Ok(b)),
                Err(e) => return Some(Err(EngineError::Arrow(e))),
            }
        }
        None
    }
}

struct ChainIter {
    ctx: EvalCtx,
    plans: std::vec::IntoIter<Plan>,
    current: Option<BatchIter>,
}

impl Iterator for ChainIter {
    type Item = Result<RecordBatch, EngineError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(ref mut cur) = self.current {
                if let Some(item) = cur.next() {
                    return Some(item);
                }
                self.current = None;
            }
            let next_plan = self.plans.next()?;
            match execute_plan_with_ctx(next_plan, self.ctx.clone()) {
                Ok(iter) => self.current = Some(iter),
                Err(e) => return Some(Err(e)),
            }
        }
    }
}

fn collect_batches(
    iter: BatchIter,
    pool: &Arc<MemoryPool>,
) -> Result<(Vec<RecordBatch>, Reservation), EngineError> {
    let mut batches = Vec::new();
    let mut res = Reservation::new(Arc::clone(pool));
    for item in iter {
        let b = item?;
        if b.num_rows() == 0 {
            continue;
        }
        let bytes = batch_slice_bytes(&b).max(b.num_rows() * 8);
        res.grow(bytes)?;
        batches.push(b);
    }
    Ok((batches, res))
}

fn exec_sort(
    child: BatchIter,
    keys: &[SortKey],
    ctx: &EvalCtx,
    pool: &Arc<MemoryPool>,
) -> Result<(Vec<RecordBatch>, Reservation), EngineError> {
    let schema = child.schema();
    let (batches, mut res) = collect_batches(child, pool)?;
    if batches.is_empty() {
        return Ok((Vec::new(), res));
    }
    let batch = if batches.len() == 1 {
        batches.into_iter().next().unwrap()
    } else {
        arrow_select::concat::concat_batches(&schema, &batches)?
    };
    let n = batch.num_rows();
    if n <= 1 {
        return Ok((vec![batch], res));
    }
    res.grow(n.saturating_mul(std::mem::size_of::<u32>()))?;
    let key_cols: Vec<ArrayRef> = keys
        .iter()
        .map(|k| {
            eval_column(&k.expr, &batch, ctx).and_then(|c| column_to_array_checked(c, n, &ctx.pool))
        })
        .collect::<Result<_, _>>()?;
    let mut indices: Vec<u32> = (0..n as u32).collect();
    indices.sort_by(|&a, &b| {
        let (ia, ib) = (a as usize, b as usize);
        for (col, key) in key_cols.iter().zip(keys) {
            let va = array_get(col.as_ref(), ia);
            let vb = array_get(col.as_ref(), ib);
            let o = cmp_sort(&va, &vb, key.desc, key.nulls_first);
            if o.is_ne() {
                return o;
            }
        }
        std::cmp::Ordering::Equal
    });
    let idx_arr = UInt32Array::from(indices);
    let sorted = arrow_select::take::take_record_batch(&batch, &idx_arr)?;
    Ok((chunk_batch(sorted), res))
}

fn chunk_batch(batch: RecordBatch) -> Vec<RecordBatch> {
    let total = batch.num_rows();
    if total <= BATCH_ROWS {
        return vec![batch];
    }
    let mut out = Vec::with_capacity(total.div_ceil(BATCH_ROWS));
    let mut off = 0;
    while off < total {
        let len = BATCH_ROWS.min(total - off);
        out.push(batch.slice(off, len));
        off += len;
    }
    out
}

/// Evaluates an aggregate's `FILTER (WHERE ...)` first and computes `args` / `order_by`
/// ONLY over the rows passing the filter so skipped rows cannot trigger evaluation errors.
struct FilteredAggBatch {
    /// Original row index -> index in `arg_cols`/`ord_cols`, or `None` if filtered out.
    row_map: Option<Vec<Option<usize>>>,
    arg_cols: Vec<ArrayRef>,
    ord_cols: Vec<ArrayRef>,
}

fn eval_agg_inputs(
    spec: &AggSpec,
    batch: &RecordBatch,
    ctx: &EvalCtx,
) -> Result<FilteredAggBatch, EngineError> {
    let n = batch.num_rows();
    if let Some(ref f_expr) = spec.filter {
        let mask_col = eval_column(f_expr, batch, ctx)?;
        let keep: Vec<bool> = match mask_col {
            ColumnVal::Scalar(v, _) => vec![v.as_bool() == Some(true); n],
            ColumnVal::Array(arr) => (0..n)
                .map(|r| array_get(arr.as_ref(), r).as_bool() == Some(true))
                .collect(),
        };
        let mut row_map = Vec::with_capacity(n);
        let mut kept = 0usize;
        for &k in &keep {
            if k {
                row_map.push(Some(kept));
                kept += 1;
            } else {
                row_map.push(None);
            }
        }
        if kept == 0 {
            return Ok(FilteredAggBatch {
                row_map: Some(row_map),
                arg_cols: Vec::new(),
                ord_cols: Vec::new(),
            });
        }
        let sub = if kept == n {
            batch.clone()
        } else {
            let mask = BooleanArray::from(keep);
            arrow_select::filter::filter_record_batch(batch, &mask)?
        };
        let sn = sub.num_rows();
        let arg_cols: Vec<ArrayRef> = spec
            .args
            .iter()
            .map(|a| {
                eval_column(a, &sub, ctx).and_then(|c| column_to_array_checked(c, sn, &ctx.pool))
            })
            .collect::<Result<_, _>>()?;
        let ord_cols: Vec<ArrayRef> = spec
            .order_by
            .iter()
            .map(|k| {
                eval_column(&k.expr, &sub, ctx)
                    .and_then(|c| column_to_array_checked(c, sn, &ctx.pool))
            })
            .collect::<Result<_, _>>()?;
        return Ok(FilteredAggBatch {
            row_map: Some(row_map),
            arg_cols,
            ord_cols,
        });
    }
    let arg_cols: Vec<ArrayRef> = spec
        .args
        .iter()
        .map(|a| eval_column(a, batch, ctx).and_then(|c| column_to_array_checked(c, n, &ctx.pool)))
        .collect::<Result<_, _>>()?;
    let ord_cols: Vec<ArrayRef> = spec
        .order_by
        .iter()
        .map(|k| {
            eval_column(&k.expr, batch, ctx).and_then(|c| column_to_array_checked(c, n, &ctx.pool))
        })
        .collect::<Result<_, _>>()?;
    Ok(FilteredAggBatch {
        row_map: None,
        arg_cols,
        ord_cols,
    })
}

fn exec_aggregate(
    child: BatchIter,
    group_by: &[BoundExpr],
    aggs: &[AggSpec],
    out_schema: &SchemaRef,
    ctx: &EvalCtx,
    pool: &Arc<MemoryPool>,
) -> Result<(Vec<RecordBatch>, Reservation), EngineError> {
    let mut res = Reservation::new(Arc::clone(pool));

    if group_by.is_empty() {
        let mut accs: Vec<Accumulator> = aggs.iter().map(Accumulator::new).collect();
        for item in child {
            let batch = item?;
            let n = batch.num_rows();
            if n == 0 {
                continue;
            }
            for (agg_spec, acc) in aggs.iter().zip(&mut accs) {
                if agg_spec.name == "count" && agg_spec.args.is_empty() && agg_spec.filter.is_none()
                {
                    acc.add_count_star(n);
                    continue;
                }
                let inputs = eval_agg_inputs(agg_spec, &batch, ctx)?;
                let mut row_args = Vec::with_capacity(inputs.arg_cols.len());
                for r in 0..n {
                    let sr = match &inputs.row_map {
                        Some(map) => match map[r] {
                            Some(idx) => idx,
                            None => continue,
                        },
                        None => r,
                    };
                    row_args.clear();
                    for ac in &inputs.arg_cols {
                        row_args.push(array_get(ac.as_ref(), sr));
                    }
                    let okeys: Vec<Val> = inputs
                        .ord_cols
                        .iter()
                        .map(|oc| array_get(oc.as_ref(), sr))
                        .collect();
                    let added = acc.update(&row_args, okeys)?;
                    if added > 0 {
                        res.grow(added)?;
                    }
                }
            }
        }
        let mut cols = Vec::with_capacity(accs.len());
        for (acc, field) in accs.into_iter().zip(out_schema.fields()) {
            let v = acc.finalize()?;
            cols.push(vals_to_array(&[v], field.data_type())?);
        }
        let batch = RecordBatch::try_new_with_options(
            Arc::clone(out_schema),
            cols,
            &RecordBatchOptions::new().with_row_count(Some(1)),
        )?;
        return Ok((vec![batch], res));
    }

    // Grouped hash aggregate
    let mut group_map: HashMap<Vec<KeyVal>, usize> = HashMap::new();
    let mut groups: Vec<(Vec<Val>, Vec<Accumulator>)> = Vec::new();

    for item in child {
        let batch = item?;
        let n = batch.num_rows();
        if n == 0 {
            continue;
        }
        let key_cols: Vec<ArrayRef> = group_by
            .iter()
            .map(|g| {
                eval_column(g, &batch, ctx).and_then(|c| column_to_array_checked(c, n, &ctx.pool))
            })
            .collect::<Result<_, _>>()?;

        let mut agg_inputs: Vec<FilteredAggBatch> = Vec::with_capacity(aggs.len());
        for spec in aggs {
            agg_inputs.push(eval_agg_inputs(spec, &batch, ctx)?);
        }

        let mut row_args = Vec::new();
        for r in 0..n {
            let vals: Vec<Val> = key_cols.iter().map(|c| array_get(c.as_ref(), r)).collect();
            let key: Vec<KeyVal> = vals.iter().cloned().map(KeyVal).collect();
            let gid = if let Some(&id) = group_map.get(&key) {
                id
            } else {
                let id = groups.len();
                let bytes: usize =
                    vals.iter().map(Val::approx_bytes).sum::<usize>() + aggs.len() * 64 + 64;
                res.grow(bytes)?;
                group_map.insert(key, id);
                let accs: Vec<Accumulator> = aggs.iter().map(Accumulator::new).collect();
                groups.push((vals, accs));
                id
            };
            let (_, accs) = &mut groups[gid];
            for (acc, inputs) in accs.iter_mut().zip(&agg_inputs) {
                let sr = match &inputs.row_map {
                    Some(map) => match map[r] {
                        Some(idx) => idx,
                        None => continue,
                    },
                    None => r,
                };
                row_args.clear();
                for ac in &inputs.arg_cols {
                    row_args.push(array_get(ac.as_ref(), sr));
                }
                let okeys: Vec<Val> = inputs
                    .ord_cols
                    .iter()
                    .map(|oc| array_get(oc.as_ref(), sr))
                    .collect();
                let added = acc.update(&row_args, okeys)?;
                if added > 0 {
                    res.grow(added)?;
                }
            }
        }
    }

    if groups.is_empty() {
        return Ok((Vec::new(), res));
    }
    let width = out_schema.fields().len();
    let num_groups = groups.len();
    let mut out_cols: Vec<Vec<Val>> = (0..width).map(|_| Vec::with_capacity(num_groups)).collect();
    for (gvals, accs) in groups {
        for (i, v) in gvals.into_iter().enumerate() {
            out_cols[i].push(v);
        }
        for (j, acc) in accs.into_iter().enumerate() {
            out_cols[group_by.len() + j].push(acc.finalize()?);
        }
    }
    let arrays: Vec<ArrayRef> = out_cols
        .iter()
        .zip(out_schema.fields())
        .map(|(col, f)| vals_to_array(col, f.data_type()))
        .collect::<Result<_, _>>()?;
    let batch = RecordBatch::try_new_with_options(
        Arc::clone(out_schema),
        arrays,
        &RecordBatchOptions::new().with_row_count(Some(num_groups)),
    )?;
    Ok((chunk_batch(batch), res))
}

#[allow(clippy::too_many_arguments)]
fn exec_join(
    left_iter: BatchIter,
    right_iter: BatchIter,
    kind: JoinKind,
    on: &[(BoundExpr, BoundExpr)],
    filter: Option<&BoundExpr>,
    out_schema: &SchemaRef,
    ctx: &EvalCtx,
    pool: &Arc<MemoryPool>,
) -> Result<(Vec<RecordBatch>, Reservation), EngineError> {
    let left_schema = left_iter.schema();
    let right_schema = right_iter.schema();
    let left_w = left_schema.fields().len();
    let right_w = right_schema.fields().len();

    let (right_batches, mut res) = collect_batches(right_iter, pool)?;
    let right_batch = if right_batches.is_empty() {
        RecordBatch::new_empty(Arc::clone(&right_schema))
    } else if right_batches.len() == 1 {
        right_batches.into_iter().next().unwrap()
    } else {
        arrow_select::concat::concat_batches(&right_schema, &right_batches)?
    };
    let rn = right_batch.num_rows();
    let mut right_matched = vec![false; rn];

    // Build hash map on right side if equi-join keys exist
    let hash_table: Option<HashMap<Vec<KeyVal>, Vec<usize>>> = if !on.is_empty() {
        let r_key_cols: Vec<ArrayRef> = on
            .iter()
            .map(|(_, re)| {
                eval_column(re, &right_batch, ctx)
                    .and_then(|c| column_to_array_checked(c, rn, &ctx.pool))
            })
            .collect::<Result<_, _>>()?;
        let mut map: HashMap<Vec<KeyVal>, Vec<usize>> = HashMap::new();
        for rr in 0..rn {
            let key: Vec<KeyVal> = r_key_cols
                .iter()
                .map(|c| KeyVal(array_get(c.as_ref(), rr)))
                .collect();
            if key.iter().any(|k| k.0.is_null()) {
                continue;
            }
            if let Some(list) = map.get_mut(&key) {
                res.grow(std::mem::size_of::<usize>())?;
                list.push(rr);
            } else {
                let bytes: usize = key.iter().map(|k| k.0.approx_bytes()).sum::<usize>() + 32;
                res.grow(bytes)?;
                map.insert(key, vec![rr]);
            }
        }
        Some(map)
    } else {
        None
    };

    let mut out_cols: Vec<Vec<Val>> = (0..left_w + right_w).map(|_| Vec::new()).collect();
    let mut total_out = 0usize;

    for item in left_iter {
        let lbatch = item?;
        let ln = lbatch.num_rows();
        if ln == 0 {
            continue;
        }
        let l_key_cols: Vec<ArrayRef> = if !on.is_empty() {
            on.iter()
                .map(|(le, _)| {
                    eval_column(le, &lbatch, ctx)
                        .and_then(|c| column_to_array_checked(c, ln, &ctx.pool))
                })
                .collect::<Result<_, _>>()?
        } else {
            Vec::new()
        };

        for lr in 0..ln {
            let candidates: Vec<usize> = if let Some(ref map) = hash_table {
                let key: Vec<KeyVal> = l_key_cols
                    .iter()
                    .map(|c| KeyVal(array_get(c.as_ref(), lr)))
                    .collect();
                if key.iter().any(|k| k.0.is_null()) {
                    Vec::new()
                } else {
                    map.get(&key).cloned().unwrap_or_default()
                }
            } else {
                (0..rn).collect()
            };

            let mut matched_any = false;
            for rr in candidates {
                if let Some(f_expr) = filter {
                    let row_batch = single_joined_batch(&lbatch, lr, &right_batch, rr, out_schema)?;
                    let ok = eval_column(f_expr, &row_batch, ctx)?.get(0).as_bool() == Some(true);
                    if !ok {
                        continue;
                    }
                }
                matched_any = true;
                right_matched[rr] = true;
                let mut row_bytes = 0usize;
                for (c, out_col) in out_cols.iter_mut().enumerate().take(left_w) {
                    let v = array_get(lbatch.column(c).as_ref(), lr);
                    row_bytes = row_bytes.saturating_add(v.approx_bytes());
                    out_col.push(v);
                }
                for c in 0..right_w {
                    let v = array_get(right_batch.column(c).as_ref(), rr);
                    row_bytes = row_bytes.saturating_add(v.approx_bytes());
                    out_cols[left_w + c].push(v);
                }
                total_out += 1;
                res.grow(row_bytes)?;
            }

            if !matched_any && matches!(kind, JoinKind::Left | JoinKind::Full) {
                let mut row_bytes = right_w.saturating_mul(std::mem::size_of::<Val>());
                for (c, out_col) in out_cols.iter_mut().enumerate().take(left_w) {
                    let v = array_get(lbatch.column(c).as_ref(), lr);
                    row_bytes = row_bytes.saturating_add(v.approx_bytes());
                    out_col.push(v);
                }
                for out_col in out_cols.iter_mut().skip(left_w).take(right_w) {
                    out_col.push(Val::Null);
                }
                total_out += 1;
                res.grow(row_bytes)?;
            }
        }
    }

    if matches!(kind, JoinKind::Right | JoinKind::Full) {
        for (rr, &matched) in right_matched.iter().enumerate() {
            if !matched {
                let mut row_bytes = left_w.saturating_mul(std::mem::size_of::<Val>());
                for out_col in out_cols.iter_mut().take(left_w) {
                    out_col.push(Val::Null);
                }
                for c in 0..right_w {
                    let v = array_get(right_batch.column(c).as_ref(), rr);
                    row_bytes = row_bytes.saturating_add(v.approx_bytes());
                    out_cols[left_w + c].push(v);
                }
                total_out += 1;
                res.grow(row_bytes)?;
            }
        }
    }

    if total_out == 0 {
        return Ok((Vec::new(), res));
    }
    let arrays: Vec<ArrayRef> = out_cols
        .iter()
        .zip(out_schema.fields())
        .map(|(col, f)| vals_to_array(col, f.data_type()))
        .collect::<Result<_, _>>()?;
    let batch = RecordBatch::try_new_with_options(
        Arc::clone(out_schema),
        arrays,
        &RecordBatchOptions::new().with_row_count(Some(total_out)),
    )?;
    Ok((chunk_batch(batch), res))
}

fn single_joined_batch(
    lbatch: &RecordBatch,
    lr: usize,
    rbatch: &RecordBatch,
    rr: usize,
    out_schema: &SchemaRef,
) -> Result<RecordBatch, EngineError> {
    let mut cols: Vec<ArrayRef> = Vec::with_capacity(lbatch.num_columns() + rbatch.num_columns());
    for c in lbatch.columns() {
        cols.push(c.slice(lr, 1));
    }
    for c in rbatch.columns() {
        cols.push(c.slice(rr, 1));
    }
    Ok(RecordBatch::try_new_with_options(
        Arc::clone(out_schema),
        cols,
        &RecordBatchOptions::new().with_row_count(Some(1)),
    )?)
}

fn exec_set_op(
    kind: SetOpKind,
    inputs: Vec<Plan>,
    out_schema: &SchemaRef,
    ctx: &EvalCtx,
    pool: &Arc<MemoryPool>,
) -> Result<(Vec<RecordBatch>, Reservation), EngineError> {
    let mut res = Reservation::new(Arc::clone(pool));
    match kind {
        SetOpKind::UnionDistinct => {
            let mut seen: HashSet<Vec<KeyVal>> = HashSet::new();
            let mut out = Vec::new();
            for plan in inputs {
                let iter = execute_plan_with_ctx(plan, ctx.clone())?;
                for item in iter {
                    let batch = item?;
                    let n = batch.num_rows();
                    let mut keep = Vec::with_capacity(n);
                    let mut any = false;
                    for r in 0..n {
                        let key: Vec<KeyVal> = batch
                            .columns()
                            .iter()
                            .map(|c| KeyVal(array_get(c.as_ref(), r)))
                            .collect();
                        let bytes: usize =
                            key.iter().map(|k| k.0.approx_bytes()).sum::<usize>() + 32;
                        if seen.insert(key) {
                            res.grow(bytes)?;
                            keep.push(true);
                            any = true;
                        } else {
                            keep.push(false);
                        }
                    }
                    if any {
                        let mask = BooleanArray::from(keep);
                        let filtered = arrow_select::filter::filter_record_batch(&batch, &mask)?;
                        res.grow(batch_slice_bytes(&filtered))?;
                        out.push(filtered);
                    }
                }
            }
            Ok((out, res))
        }
        SetOpKind::Intersect
        | SetOpKind::IntersectAll
        | SetOpKind::Except
        | SetOpKind::ExceptAll => {
            let mut it = inputs.into_iter();
            let left = it.next().unwrap();
            let right = it.next().unwrap();
            let mut right_counts: HashMap<Vec<KeyVal>, u64> = HashMap::new();
            for item in execute_plan_with_ctx(right, ctx.clone())? {
                let batch = item?;
                for r in 0..batch.num_rows() {
                    let key: Vec<KeyVal> = batch
                        .columns()
                        .iter()
                        .map(|c| KeyVal(array_get(c.as_ref(), r)))
                        .collect();
                    if let Some(c) = right_counts.get_mut(&key) {
                        *c = c.checked_add(1).ok_or_else(|| {
                            EngineError::Execution("set operation count overflow".into())
                        })?;
                    } else {
                        let bytes: usize =
                            key.iter().map(|k| k.0.approx_bytes()).sum::<usize>() + 40;
                        res.grow(bytes)?;
                        right_counts.insert(key, 1);
                    }
                }
            }
            let mut emitted: HashSet<Vec<KeyVal>> = HashSet::new();
            let mut out = Vec::new();
            for item in execute_plan_with_ctx(left, ctx.clone())? {
                let batch = item?;
                let n = batch.num_rows();
                let mut keep = Vec::with_capacity(n);
                let mut any = false;
                for r in 0..n {
                    let key: Vec<KeyVal> = batch
                        .columns()
                        .iter()
                        .map(|c| KeyVal(array_get(c.as_ref(), r)))
                        .collect();
                    let take = match kind {
                        SetOpKind::Intersect => {
                            if right_counts.contains_key(&key) {
                                let bytes: usize =
                                    key.iter().map(|k| k.0.approx_bytes()).sum::<usize>() + 32;
                                if emitted.insert(key) {
                                    res.grow(bytes)?;
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        }
                        SetOpKind::IntersectAll => match right_counts.get_mut(&key) {
                            Some(c) if *c > 0 => {
                                *c -= 1;
                                true
                            }
                            _ => false,
                        },
                        SetOpKind::Except => {
                            if !right_counts.contains_key(&key) {
                                let bytes: usize =
                                    key.iter().map(|k| k.0.approx_bytes()).sum::<usize>() + 32;
                                if emitted.insert(key) {
                                    res.grow(bytes)?;
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        }
                        SetOpKind::ExceptAll => match right_counts.get_mut(&key) {
                            Some(c) if *c > 0 => {
                                *c -= 1;
                                false
                            }
                            _ => true,
                        },
                        SetOpKind::UnionAll | SetOpKind::UnionDistinct => unreachable!(),
                    };
                    keep.push(take);
                    any |= take;
                }
                if any {
                    let mask = BooleanArray::from(keep);
                    let filtered = arrow_select::filter::filter_record_batch(&batch, &mask)?;
                    res.grow(batch_slice_bytes(&filtered))?;
                    out.push(filtered);
                }
            }
            let _ = out_schema;
            Ok((out, res))
        }
        SetOpKind::UnionAll => unreachable!(),
    }
}

fn exec_explain(
    inner: Plan,
    analyze: bool,
    verbose: bool,
    format: ExplainFormat,
    ctx: &EvalCtx,
) -> Result<RecordBatch, EngineError> {
    let schema = explain_schema();
    if !analyze {
        let mut kinds = Vec::new();
        let mut texts = Vec::new();
        match format {
            ExplainFormat::Indent => {
                kinds.push("logical_plan".to_string());
                texts.push(format_plan_indent(&inner, 0, None));
                kinds.push("physical_plan".to_string());
                texts.push(format_plan_indent(&inner, 0, None));
            }
            ExplainFormat::PgJson => {
                kinds.push("physical_plan".to_string());
                texts.push(format_plan_pgjson(&inner, None).to_string());
            }
        }
        return Ok(RecordBatch::try_new(
            schema,
            vec![
                Arc::new(StringArray::from(kinds)),
                Arc::new(StringArray::from(texts)),
            ],
        )?);
    }

    let start = Instant::now();
    let iter = execute_plan_with_ctx(inner.clone(), ctx.clone())?;
    let mut total_rows = 0u64;
    for batch in iter {
        total_rows = total_rows.saturating_add(batch?.num_rows() as u64);
    }
    let duration = start.elapsed();

    let mut kinds = vec!["Plan with Metrics".to_string()];
    let mut texts = Vec::new();
    match format {
        ExplainFormat::PgJson => {
            texts.push(format_plan_pgjson(&inner, Some(total_rows)).to_string());
        }
        ExplainFormat::Indent => {
            let tree = format_plan_indent(&inner, 0, Some(total_rows));
            texts.push(tree.clone());
            if verbose {
                kinds.push("Plan with Full Metrics".into());
                texts.push(tree);
                kinds.push("Output Rows".into());
                texts.push(total_rows.to_string());
                kinds.push("Duration".into());
                texts.push(format!("{duration:?}"));
            }
        }
    }
    Ok(RecordBatch::try_new(
        schema,
        vec![
            Arc::new(StringArray::from(kinds)),
            Arc::new(StringArray::from(texts)),
        ],
    )?)
}

fn plan_node_label(p: &Plan) -> String {
    match p {
        Plan::Scan { table, .. } => format!("TableScanExec: {table}"),
        Plan::Empty { .. } => "PlaceholderRowExec".into(),
        Plan::Values { .. } => "ValuesExec".into(),
        Plan::Filter { .. } => "FilterExec".into(),
        Plan::Project { .. } => "ProjectionExec".into(),
        Plan::Unnest { .. } => "UnnestExec".into(),
        Plan::Limit { offset, limit, .. } => {
            format!("LimitExec: offset={offset}, limit={limit:?}")
        }
        Plan::Sort { .. } => "SortExec".into(),
        Plan::Distinct { .. } => "DistinctExec".into(),
        Plan::Aggregate { .. } => "AggregateExec".into(),
        Plan::Window { .. } => "WindowAggExec".into(),
        Plan::Join { kind, .. } => format!("HashJoinExec: {kind:?}"),
        Plan::SetOp {
            kind: SetOpKind::UnionAll,
            ..
        } => "ChainExec".into(),
        Plan::SetOp { kind, .. } => format!("SetOpExec: {kind:?}"),
        Plan::Explain {
            analyze: true,
            verbose,
            ..
        } => format!("AnalyzeExec verbose={verbose}"),
        Plan::Explain { .. } => "ExplainExec".into(),
    }
}

fn plan_children(p: &Plan) -> Vec<&Plan> {
    match p {
        Plan::Scan { .. } | Plan::Empty { .. } | Plan::Values { .. } => Vec::new(),
        Plan::Filter { input, .. }
        | Plan::Project { input, .. }
        | Plan::Unnest { input, .. }
        | Plan::Limit { input, .. }
        | Plan::Sort { input, .. }
        | Plan::Distinct { input }
        | Plan::Aggregate { input, .. }
        | Plan::Window { input, .. }
        | Plan::Explain { input, .. } => vec![input.as_ref()],
        Plan::Join { left, right, .. } => vec![left.as_ref(), right.as_ref()],
        Plan::SetOp { inputs, .. } => inputs.iter().collect(),
    }
}

fn plan_has_scalar_subquery(p: &Plan) -> bool {
    match p {
        Plan::Project { exprs, .. } => exprs.iter().any(BoundExpr::has_scalar_subquery),
        Plan::Filter { predicate, .. } => predicate.has_scalar_subquery(),
        _ => false,
    }
}

fn format_plan_indent(p: &Plan, depth: usize, root_rows: Option<u64>) -> String {
    let mut lines = Vec::new();
    let pad = "  ".repeat(depth);
    let metrics = match root_rows {
        Some(n) => format!(", metrics=[output_rows={n}]"),
        None => String::new(),
    };
    lines.push(format!("{pad}{}{metrics}", plan_node_label(p)));
    if plan_has_scalar_subquery(p) {
        let sub_pad = "  ".repeat(depth + 1);
        lines.push(format!("{sub_pad}ScalarSubqueryExec"));
    }
    for child in plan_children(p) {
        lines.push(format_plan_indent(child, depth + 1, None));
    }
    lines.join("\n")
}

fn format_plan_pgjson(p: &Plan, root_rows: Option<u64>) -> serde_json::Value {
    fn node(p: &Plan, rows: Option<u64>) -> serde_json::Value {
        let node_type = match p {
            Plan::SetOp {
                kind: SetOpKind::UnionAll,
                ..
            } => "ChainExec".to_string(),
            Plan::Explain { analyze: true, .. } => "AnalyzeExec".to_string(),
            other => plan_node_label(other)
                .split(':')
                .next()
                .unwrap_or("Exec")
                .to_string(),
        };
        let children: Vec<serde_json::Value> = plan_children(p)
            .into_iter()
            .map(|c| node(c, None))
            .collect();
        let mut obj = serde_json::Map::new();
        obj.insert("Node Type".into(), json!(node_type));
        if let Some(n) = rows {
            obj.insert("Actual Rows".into(), json!(n));
        }
        if !children.is_empty() {
            obj.insert("Plans".into(), serde_json::Value::Array(children));
        }
        serde_json::Value::Object(obj)
    }
    json!([{ "Plan": node(p, root_rows) }])
}
