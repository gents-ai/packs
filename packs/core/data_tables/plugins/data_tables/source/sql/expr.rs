//! Expression evaluator: columnar fast paths, lazy short-circuiting for CASE / COALESCE / AND / OR,
//! checked integer & decimal arithmetic, 3-valued SQL logic, LIKE/ILIKE, nested indexing,
//! and cached uncorrelated subquery execution.
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use arrow_array::RecordBatch;
use arrow_schema::DataType;
use chrono::{DateTime, Utc};
use regex::Regex;

use crate::engine::EngineError;
use crate::sql::functions::{compile_regex, eval_func, list_index_1based, slice_list};
use crate::sql::memory::{MemoryPool, Reservation};
use crate::sql::value::{
    ColumnVal, KeyVal, Val, array_get, array_is_null, array_null_mask, cast_val,
    check_decimal_precision, cmp_sql, decimal_pow10, is_integer, try_naive_dt_to_ts, val_to_string,
    val_total_eq, vals_to_array,
};
use crate::sql::{BinOp, BoundExpr, IndexKey, Plan, UnOp};

type InSubqueryEntry = (Arc<HashSet<KeyVal>>, bool, Reservation);

#[derive(Default)]
struct QueryCache {
    regexes: HashMap<(String, String), Regex>,
    scalar_subqueries: HashMap<usize, Val>,
    exists_subqueries: HashMap<usize, bool>,
    in_subqueries: HashMap<usize, InSubqueryEntry>,
}

/// Runtime context shared across a single query execution (memory pool,
/// stable query timestamp, compiled regex cache, and uncorrelated subquery cache).
#[derive(Clone)]
pub struct EvalCtx {
    pub pool: Arc<MemoryPool>,
    pub now_utc: DateTime<Utc>,
    cache: Arc<Mutex<QueryCache>>,
}

impl EvalCtx {
    pub fn new(pool: Arc<MemoryPool>) -> Self {
        Self {
            pool,
            now_utc: Utc::now(),
            cache: Arc::new(Mutex::new(QueryCache::default())),
        }
    }

    pub fn regex(&self, pat: &str, flags: &str) -> Result<Regex, EngineError> {
        let key = (pat.to_string(), flags.to_string());
        if let Ok(guard) = self.cache.lock()
            && let Some(re) = guard.regexes.get(&key)
        {
            return Ok(re.clone());
        }
        let re = compile_regex(pat, flags)?;
        if let Ok(mut guard) = self.cache.lock()
            && guard.regexes.len() < 256
        {
            guard.regexes.insert(key, re.clone());
        }
        Ok(re)
    }
}

/// Evaluates `expr` over `batch`, returning either a broadcast scalar or a per-row Arrow array.
pub fn eval_column(
    expr: &BoundExpr,
    batch: &RecordBatch,
    ctx: &EvalCtx,
) -> Result<ColumnVal, EngineError> {
    let n = batch.num_rows();
    match expr {
        BoundExpr::Col(idx, _) => Ok(ColumnVal::Array(Arc::clone(batch.column(*idx)))),
        BoundExpr::Lit(v, dt) => Ok(ColumnVal::Scalar(v.clone(), dt.clone())),
        BoundExpr::ScalarSubquery { id, plan, ty } => {
            let v = eval_scalar_subquery(*id, plan, ctx)?;
            Ok(ColumnVal::Scalar(v, ty.clone()))
        }
        BoundExpr::Exists { id, plan, negated } => {
            let exists = eval_exists_subquery(*id, plan, ctx)?;
            Ok(ColumnVal::Scalar(
                Val::Bool(if *negated { !exists } else { exists }),
                DataType::Boolean,
            ))
        }
        BoundExpr::InSubquery {
            id,
            expr: inner,
            plan,
            negated,
        } => {
            let (set, has_null) = eval_in_subquery_set(*id, plan, ctx)?;
            let col = eval_column(inner, batch, ctx)?;
            match col {
                ColumnVal::Scalar(v, _) => {
                    let res = eval_in_set(&v, &set, has_null, *negated);
                    Ok(ColumnVal::Scalar(res, DataType::Boolean))
                }
                ColumnVal::Array(arr) => {
                    let mut out = Vec::with_capacity(n);
                    for i in 0..n {
                        out.push(eval_in_set(
                            &array_get(arr.as_ref(), i),
                            &set,
                            has_null,
                            *negated,
                        ));
                    }
                    Ok(ColumnVal::Array(vals_to_array(&out, &DataType::Boolean)?))
                }
            }
        }
        BoundExpr::InList {
            expr: inner,
            list,
            negated,
        } => {
            let col = eval_column(inner, batch, ctx)?;
            // Fast path: if all list items are literals, build a hash set once per batch.
            if list.iter().all(|e| matches!(e, BoundExpr::Lit(..))) {
                let mut set = HashSet::with_capacity(list.len());
                let mut has_null = false;
                for item in list {
                    if let BoundExpr::Lit(v, _) = item {
                        if v.is_null() {
                            has_null = true;
                        } else {
                            set.insert(KeyVal(v.clone()));
                        }
                    }
                }
                return match col {
                    ColumnVal::Scalar(v, _) => Ok(ColumnVal::Scalar(
                        eval_in_set(&v, &set, has_null, *negated),
                        DataType::Boolean,
                    )),
                    ColumnVal::Array(arr) => {
                        let mut out = Vec::with_capacity(n);
                        for i in 0..n {
                            out.push(eval_in_set(
                                &array_get(arr.as_ref(), i),
                                &set,
                                has_null,
                                *negated,
                            ));
                        }
                        Ok(ColumnVal::Array(vals_to_array(&out, &DataType::Boolean)?))
                    }
                };
            }
            let item_cols: Vec<ColumnVal> = list
                .iter()
                .map(|e| eval_column(e, batch, ctx))
                .collect::<Result<_, _>>()?;
            if matches!(col, ColumnVal::Scalar(..))
                && item_cols.iter().all(|c| matches!(c, ColumnVal::Scalar(..)))
            {
                let v = col.get(0);
                let items: Vec<Val> = item_cols.iter().map(|c| c.get(0)).collect();
                return Ok(ColumnVal::Scalar(
                    eval_in_slice(&v, &items, *negated),
                    DataType::Boolean,
                ));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                let v = col.get(i);
                let items: Vec<Val> = item_cols.iter().map(|c| c.get(i)).collect();
                out.push(eval_in_slice(&v, &items, *negated));
            }
            Ok(ColumnVal::Array(vals_to_array(&out, &DataType::Boolean)?))
        }
        BoundExpr::Binary {
            left,
            op: BinOp::And,
            right,
            ..
        } => {
            // Short-circuit `AND` per row so `d <> 0 AND n / d > 2` never divides by zero.
            let l = eval_column(left, batch, ctx)?;
            if let ColumnVal::Scalar(lv, _) = &l {
                if lv.as_bool() == Some(false) {
                    return Ok(ColumnVal::Scalar(Val::Bool(false), DataType::Boolean));
                }
                let r = eval_column(right, batch, ctx)?;
                if let ColumnVal::Scalar(rv, _) = &r {
                    return Ok(ColumnVal::Scalar(
                        sql_and(lv.as_bool(), rv.as_bool()).map_or(Val::Null, Val::Bool),
                        DataType::Boolean,
                    ));
                }
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    out.push(
                        sql_and(lv.as_bool(), r.get(i).as_bool()).map_or(Val::Null, Val::Bool),
                    );
                }
                return Ok(ColumnVal::Array(vals_to_array(&out, &DataType::Boolean)?));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                let lb = l.get(i).as_bool();
                if lb == Some(false) {
                    out.push(Val::Bool(false));
                } else {
                    let rb = eval_row(right, batch, i, ctx)?.as_bool();
                    out.push(sql_and(lb, rb).map_or(Val::Null, Val::Bool));
                }
            }
            Ok(ColumnVal::Array(vals_to_array(&out, &DataType::Boolean)?))
        }
        BoundExpr::Binary {
            left,
            op: BinOp::Or,
            right,
            ..
        } => {
            // Short-circuit `OR` per row so `d = 0 OR n / d > 2` never divides by zero.
            let l = eval_column(left, batch, ctx)?;
            if let ColumnVal::Scalar(lv, _) = &l {
                if lv.as_bool() == Some(true) {
                    return Ok(ColumnVal::Scalar(Val::Bool(true), DataType::Boolean));
                }
                let r = eval_column(right, batch, ctx)?;
                if let ColumnVal::Scalar(rv, _) = &r {
                    return Ok(ColumnVal::Scalar(
                        sql_or(lv.as_bool(), rv.as_bool()).map_or(Val::Null, Val::Bool),
                        DataType::Boolean,
                    ));
                }
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    out.push(sql_or(lv.as_bool(), r.get(i).as_bool()).map_or(Val::Null, Val::Bool));
                }
                return Ok(ColumnVal::Array(vals_to_array(&out, &DataType::Boolean)?));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                let lb = l.get(i).as_bool();
                if lb == Some(true) {
                    out.push(Val::Bool(true));
                } else {
                    let rb = eval_row(right, batch, i, ctx)?.as_bool();
                    out.push(sql_or(lb, rb).map_or(Val::Null, Val::Bool));
                }
            }
            Ok(ColumnVal::Array(vals_to_array(&out, &DataType::Boolean)?))
        }
        BoundExpr::Binary {
            left,
            op,
            right,
            ty,
        } => {
            let l = eval_column(left, batch, ctx)?;
            let r = eval_column(right, batch, ctx)?;
            if let (ColumnVal::Scalar(lv, _), ColumnVal::Scalar(rv, _)) = (&l, &r) {
                let res = eval_binary(lv, *op, rv, ty)?;
                return Ok(ColumnVal::Scalar(res, ty.clone()));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                out.push(eval_binary(&l.get(i), *op, &r.get(i), ty)?);
            }
            Ok(ColumnVal::Array(vals_to_array(&out, ty)?))
        }
        BoundExpr::Unary {
            op,
            expr: inner,
            ty,
        } => {
            let c = eval_column(inner, batch, ctx)?;
            if let ColumnVal::Scalar(v, _) = &c {
                return Ok(ColumnVal::Scalar(eval_unary(*op, v, ty)?, ty.clone()));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                out.push(eval_unary(*op, &c.get(i), ty)?);
            }
            Ok(ColumnVal::Array(vals_to_array(&out, ty)?))
        }
        BoundExpr::Cast {
            expr: inner,
            ty,
            try_cast,
        } => {
            let c = eval_column(inner, batch, ctx)?;
            if let ColumnVal::Scalar(v, _) = &c {
                return Ok(ColumnVal::Scalar(cast_val(v, ty, *try_cast)?, ty.clone()));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                out.push(cast_val(&c.get(i), ty, *try_cast)?);
            }
            Ok(ColumnVal::Array(vals_to_array(&out, ty)?))
        }
        BoundExpr::IsNull {
            expr: inner,
            negated,
        } => {
            let c = eval_column(inner, batch, ctx)?;
            match c {
                ColumnVal::Scalar(v, _) => {
                    let is = v.is_null();
                    Ok(ColumnVal::Scalar(
                        Val::Bool(if *negated { !is } else { is }),
                        DataType::Boolean,
                    ))
                }
                ColumnVal::Array(arr) => {
                    let mask = array_null_mask(arr.as_ref());
                    let out: Vec<Val> = mask
                        .into_iter()
                        .map(|is| Val::Bool(if *negated { !is } else { is }))
                        .collect();
                    Ok(ColumnVal::Array(vals_to_array(&out, &DataType::Boolean)?))
                }
            }
        }
        BoundExpr::IsBool {
            expr: inner,
            target,
            negated,
        } => {
            let c = eval_column(inner, batch, ctx)?;
            let eval_one = |v: &Val| {
                let matches = v.as_bool() == Some(*target);
                Val::Bool(if *negated { !matches } else { matches })
            };
            if let ColumnVal::Scalar(v, _) = &c {
                return Ok(ColumnVal::Scalar(eval_one(v), DataType::Boolean));
            }
            let out: Vec<Val> = (0..n).map(|i| eval_one(&c.get(i))).collect();
            Ok(ColumnVal::Array(vals_to_array(&out, &DataType::Boolean)?))
        }
        BoundExpr::IsDistinct {
            left,
            right,
            negated,
        } => {
            let l = eval_column(left, batch, ctx)?;
            let r = eval_column(right, batch, ctx)?;
            let eval_one = |lv: &Val, rv: &Val| {
                let eq = val_total_eq(lv, rv);
                Val::Bool(if *negated { eq } else { !eq })
            };
            if let (ColumnVal::Scalar(lv, _), ColumnVal::Scalar(rv, _)) = (&l, &r) {
                return Ok(ColumnVal::Scalar(eval_one(lv, rv), DataType::Boolean));
            }
            let out: Vec<Val> = (0..n).map(|i| eval_one(&l.get(i), &r.get(i))).collect();
            Ok(ColumnVal::Array(vals_to_array(&out, &DataType::Boolean)?))
        }
        BoundExpr::Between {
            expr: inner,
            low,
            high,
            negated,
        } => {
            let v = eval_column(inner, batch, ctx)?;
            let lo = eval_column(low, batch, ctx)?;
            let hi = eval_column(high, batch, ctx)?;
            let eval_one = |x: &Val, a: &Val, b: &Val| {
                let ge = cmp_sql(x, a).map(|o| !o.is_lt());
                let le = cmp_sql(x, b).map(|o| !o.is_gt());
                let between = sql_and(ge, le);
                match between {
                    None => Val::Null,
                    Some(res) => Val::Bool(if *negated { !res } else { res }),
                }
            };
            if let (ColumnVal::Scalar(xv, _), ColumnVal::Scalar(av, _), ColumnVal::Scalar(bv, _)) =
                (&v, &lo, &hi)
            {
                return Ok(ColumnVal::Scalar(eval_one(xv, av, bv), DataType::Boolean));
            }
            let out: Vec<Val> = (0..n)
                .map(|i| eval_one(&v.get(i), &lo.get(i), &hi.get(i)))
                .collect();
            Ok(ColumnVal::Array(vals_to_array(&out, &DataType::Boolean)?))
        }
        BoundExpr::Like {
            expr: inner,
            pattern,
            escape,
            case_insensitive,
            negated,
        } => {
            let v = eval_column(inner, batch, ctx)?;
            let p = eval_column(pattern, batch, ctx)?;
            let eval_one = |s: &Val, pat: &Val| -> Result<Val, EngineError> {
                if s.is_null() || pat.is_null() {
                    return Ok(Val::Null);
                }
                let matched = like_match(
                    &val_to_string(s),
                    &val_to_string(pat),
                    *escape,
                    *case_insensitive,
                )?;
                Ok(Val::Bool(if *negated { !matched } else { matched }))
            };
            if let (ColumnVal::Scalar(sv, _), ColumnVal::Scalar(pv, _)) = (&v, &p) {
                return Ok(ColumnVal::Scalar(eval_one(sv, pv)?, DataType::Boolean));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                out.push(eval_one(&v.get(i), &p.get(i))?);
            }
            Ok(ColumnVal::Array(vals_to_array(&out, &DataType::Boolean)?))
        }
        BoundExpr::Case {
            operand,
            when_then,
            else_expr,
            ty,
        } => {
            // Evaluate CASE lazily per row so untaken THEN/ELSE branches cannot error
            // (e.g., `CASE WHEN d = 0 THEN NULL ELSE n / d END`).
            if is_const_expr(expr) {
                let v = eval_case_row(
                    operand.as_deref(),
                    when_then,
                    else_expr.as_deref(),
                    ty,
                    batch,
                    0,
                    ctx,
                )?;
                return Ok(ColumnVal::Scalar(v, ty.clone()));
            }
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                out.push(eval_case_row(
                    operand.as_deref(),
                    when_then,
                    else_expr.as_deref(),
                    ty,
                    batch,
                    i,
                    ctx,
                )?);
            }
            Ok(ColumnVal::Array(vals_to_array(&out, ty)?))
        }
        BoundExpr::Func { name, args, ty } => {
            if name == "typeof" {
                let t = args
                    .first()
                    .map(BoundExpr::data_type)
                    .unwrap_or(DataType::Null);
                return Ok(ColumnVal::Scalar(
                    Val::Str(crate::render::type_name(&t)),
                    DataType::Utf8,
                ));
            }
            if matches!(name.as_str(), "coalesce" | "ifnull" | "nvl") {
                // Lazy short-circuit evaluation for COALESCE/IFNULL/NVL.
                if is_const_expr(expr) {
                    let v = eval_coalesce_row(args, ty, batch, 0, ctx)?;
                    return Ok(ColumnVal::Scalar(v, ty.clone()));
                }
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    out.push(eval_coalesce_row(args, ty, batch, i, ctx)?);
                }
                return Ok(ColumnVal::Array(vals_to_array(&out, ty)?));
            }
            let arg_cols: Vec<ColumnVal> = args
                .iter()
                .map(|a| eval_column(a, batch, ctx))
                .collect::<Result<_, _>>()?;
            if arg_cols.iter().all(|c| matches!(c, ColumnVal::Scalar(..))) {
                let vals: Vec<Val> = arg_cols.iter().map(|c| c.get(0)).collect();
                return Ok(ColumnVal::Scalar(
                    eval_func(name, &vals, ty, ctx)?,
                    ty.clone(),
                ));
            }
            let mut out = Vec::with_capacity(n);
            let mut row_args = Vec::with_capacity(arg_cols.len());
            for i in 0..n {
                row_args.clear();
                for c in &arg_cols {
                    row_args.push(c.get(i));
                }
                out.push(eval_func(name, &row_args, ty, ctx)?);
            }
            Ok(ColumnVal::Array(vals_to_array(&out, ty)?))
        }
        BoundExpr::Index {
            expr: inner,
            index,
            ty,
        } => {
            let base = eval_column(inner, batch, ctx)?;
            match index {
                IndexKey::Field(fname) => {
                    let get_field = |v: &Val| match v {
                        Val::Struct(items, _) => items
                            .iter()
                            .find(|(k, _)| k == fname)
                            .map(|(_, v)| v.clone())
                            .unwrap_or(Val::Null),
                        Val::Map(entries, _) => {
                            let key = Val::Str(fname.clone());
                            entries
                                .iter()
                                .find(|(k, _)| val_total_eq(k, &key))
                                .map(|(_, v)| v.clone())
                                .unwrap_or(Val::Null)
                        }
                        _ => Val::Null,
                    };
                    if let ColumnVal::Scalar(v, _) = &base {
                        return Ok(ColumnVal::Scalar(get_field(v), ty.clone()));
                    }
                    let out: Vec<Val> = (0..n).map(|i| get_field(&base.get(i))).collect();
                    Ok(ColumnVal::Array(vals_to_array(&out, ty)?))
                }
                IndexKey::Pos(pos_expr) => {
                    let pos = eval_column(pos_expr, batch, ctx)?;
                    let get_pos = |v: &Val, p: &Val| match (v, p.as_i64()) {
                        (Val::List(arr), Some(idx)) => list_index_1based(arr, idx),
                        (Val::Map(entries, _), _) if !p.is_null() => entries
                            .iter()
                            .find(|(k, _)| val_total_eq(k, p))
                            .map(|(_, val)| val.clone())
                            .unwrap_or(Val::Null),
                        _ => Val::Null,
                    };
                    if let (ColumnVal::Scalar(v, _), ColumnVal::Scalar(p, _)) = (&base, &pos) {
                        return Ok(ColumnVal::Scalar(get_pos(v, p), ty.clone()));
                    }
                    let out: Vec<Val> =
                        (0..n).map(|i| get_pos(&base.get(i), &pos.get(i))).collect();
                    Ok(ColumnVal::Array(vals_to_array(&out, ty)?))
                }
                IndexKey::Slice(lo_e, hi_e) => {
                    let lo = lo_e
                        .as_deref()
                        .map(|e| eval_column(e, batch, ctx))
                        .transpose()?;
                    let hi = hi_e
                        .as_deref()
                        .map(|e| eval_column(e, batch, ctx))
                        .transpose()?;
                    let do_slice = |i: usize| match base.get(i) {
                        Val::List(arr) => {
                            let s = lo.as_ref().and_then(|c| c.get(i).as_i64());
                            let e = hi.as_ref().and_then(|c| c.get(i).as_i64());
                            Val::List(slice_list(&arr, s, e))
                        }
                        _ => Val::Null,
                    };
                    if matches!(base, ColumnVal::Scalar(..))
                        && lo
                            .as_ref()
                            .is_none_or(|c| matches!(c, ColumnVal::Scalar(..)))
                        && hi
                            .as_ref()
                            .is_none_or(|c| matches!(c, ColumnVal::Scalar(..)))
                    {
                        return Ok(ColumnVal::Scalar(do_slice(0), ty.clone()));
                    }
                    let out: Vec<Val> = (0..n).map(do_slice).collect();
                    Ok(ColumnVal::Array(vals_to_array(&out, ty)?))
                }
            }
        }
    }
}

fn is_const_expr(expr: &BoundExpr) -> bool {
    match expr {
        BoundExpr::Col(..) => false,
        BoundExpr::Lit(..) | BoundExpr::ScalarSubquery { .. } | BoundExpr::Exists { .. } => true,
        BoundExpr::Binary { left, right, .. } | BoundExpr::IsDistinct { left, right, .. } => {
            is_const_expr(left) && is_const_expr(right)
        }
        BoundExpr::Unary { expr, .. }
        | BoundExpr::Cast { expr, .. }
        | BoundExpr::IsNull { expr, .. }
        | BoundExpr::IsBool { expr, .. }
        | BoundExpr::InSubquery { expr, .. } => is_const_expr(expr),
        BoundExpr::Between {
            expr, low, high, ..
        } => is_const_expr(expr) && is_const_expr(low) && is_const_expr(high),
        BoundExpr::InList { expr, list, .. } => {
            is_const_expr(expr) && list.iter().all(is_const_expr)
        }
        BoundExpr::Like { expr, pattern, .. } => is_const_expr(expr) && is_const_expr(pattern),
        BoundExpr::Case {
            operand,
            when_then,
            else_expr,
            ..
        } => {
            operand.as_deref().is_none_or(is_const_expr)
                && when_then
                    .iter()
                    .all(|(w, t)| is_const_expr(w) && is_const_expr(t))
                && else_expr.as_deref().is_none_or(is_const_expr)
        }
        BoundExpr::Func { args, .. } => args.iter().all(is_const_expr),
        BoundExpr::Index { expr, index, .. } => {
            is_const_expr(expr)
                && match index {
                    IndexKey::Field(_) => true,
                    IndexKey::Pos(p) => is_const_expr(p),
                    IndexKey::Slice(a, b) => {
                        a.as_deref().is_none_or(is_const_expr)
                            && b.as_deref().is_none_or(is_const_expr)
                    }
                }
        }
    }
}

fn eval_case_row(
    operand: Option<&BoundExpr>,
    when_then: &[(BoundExpr, BoundExpr)],
    else_expr: Option<&BoundExpr>,
    ty: &DataType,
    batch: &RecordBatch,
    row: usize,
    ctx: &EvalCtx,
) -> Result<Val, EngineError> {
    let op_v = operand.map(|e| eval_row(e, batch, row, ctx)).transpose()?;
    for (w, t) in when_then {
        let wv = eval_row(w, batch, row, ctx)?;
        let matched = match &op_v {
            None => wv.as_bool() == Some(true),
            Some(ov) => !ov.is_null() && !wv.is_null() && val_total_eq(ov, &wv),
        };
        if matched {
            let tv = eval_row(t, batch, row, ctx)?;
            return cast_val(&tv, ty, false);
        }
    }
    match else_expr {
        Some(el) => {
            let ev = eval_row(el, batch, row, ctx)?;
            cast_val(&ev, ty, false)
        }
        None => Ok(Val::Null),
    }
}

fn eval_coalesce_row(
    args: &[BoundExpr],
    ty: &DataType,
    batch: &RecordBatch,
    row: usize,
    ctx: &EvalCtx,
) -> Result<Val, EngineError> {
    for a in args {
        let v = eval_row(a, batch, row, ctx)?;
        if !v.is_null() {
            return cast_val(&v, ty, false);
        }
    }
    Ok(Val::Null)
}

/// Evaluates `expr` on a single row `row` of `batch`, preserving short-circuiting.
fn eval_row(
    expr: &BoundExpr,
    batch: &RecordBatch,
    row: usize,
    ctx: &EvalCtx,
) -> Result<Val, EngineError> {
    match expr {
        BoundExpr::Col(idx, _) => Ok(array_get(batch.column(*idx).as_ref(), row)),
        BoundExpr::Lit(v, _) => Ok(v.clone()),
        BoundExpr::ScalarSubquery { id, plan, .. } => eval_scalar_subquery(*id, plan, ctx),
        BoundExpr::Exists { id, plan, negated } => {
            let exists = eval_exists_subquery(*id, plan, ctx)?;
            Ok(Val::Bool(if *negated { !exists } else { exists }))
        }
        BoundExpr::InSubquery {
            id,
            expr: inner,
            plan,
            negated,
        } => {
            let (set, has_null) = eval_in_subquery_set(*id, plan, ctx)?;
            let v = eval_row(inner, batch, row, ctx)?;
            Ok(eval_in_set(&v, &set, has_null, *negated))
        }
        BoundExpr::InList {
            expr: inner,
            list,
            negated,
        } => {
            let v = eval_row(inner, batch, row, ctx)?;
            let mut items = Vec::with_capacity(list.len());
            for item in list {
                items.push(eval_row(item, batch, row, ctx)?);
            }
            Ok(eval_in_slice(&v, &items, *negated))
        }
        BoundExpr::Binary {
            left,
            op: BinOp::And,
            right,
            ..
        } => {
            let lb = eval_row(left, batch, row, ctx)?.as_bool();
            if lb == Some(false) {
                return Ok(Val::Bool(false));
            }
            let rb = eval_row(right, batch, row, ctx)?.as_bool();
            Ok(sql_and(lb, rb).map_or(Val::Null, Val::Bool))
        }
        BoundExpr::Binary {
            left,
            op: BinOp::Or,
            right,
            ..
        } => {
            let lb = eval_row(left, batch, row, ctx)?.as_bool();
            if lb == Some(true) {
                return Ok(Val::Bool(true));
            }
            let rb = eval_row(right, batch, row, ctx)?.as_bool();
            Ok(sql_or(lb, rb).map_or(Val::Null, Val::Bool))
        }
        BoundExpr::Binary {
            left,
            op,
            right,
            ty,
        } => {
            let lv = eval_row(left, batch, row, ctx)?;
            let rv = eval_row(right, batch, row, ctx)?;
            eval_binary(&lv, *op, &rv, ty)
        }
        BoundExpr::Unary {
            op,
            expr: inner,
            ty,
        } => {
            let v = eval_row(inner, batch, row, ctx)?;
            eval_unary(*op, &v, ty)
        }
        BoundExpr::Cast {
            expr: inner,
            ty,
            try_cast,
        } => {
            let v = eval_row(inner, batch, row, ctx)?;
            cast_val(&v, ty, *try_cast)
        }
        BoundExpr::IsNull {
            expr: inner,
            negated,
        } => {
            let is = match inner.as_ref() {
                BoundExpr::Col(idx, _) => array_is_null(batch.column(*idx).as_ref(), row),
                _ => eval_row(inner, batch, row, ctx)?.is_null(),
            };
            Ok(Val::Bool(if *negated { !is } else { is }))
        }
        BoundExpr::IsBool {
            expr: inner,
            target,
            negated,
        } => {
            let v = eval_row(inner, batch, row, ctx)?;
            let matches = v.as_bool() == Some(*target);
            Ok(Val::Bool(if *negated { !matches } else { matches }))
        }
        BoundExpr::IsDistinct {
            left,
            right,
            negated,
        } => {
            let lv = eval_row(left, batch, row, ctx)?;
            let rv = eval_row(right, batch, row, ctx)?;
            let eq = val_total_eq(&lv, &rv);
            Ok(Val::Bool(if *negated { eq } else { !eq }))
        }
        BoundExpr::Between {
            expr: inner,
            low,
            high,
            negated,
        } => {
            let x = eval_row(inner, batch, row, ctx)?;
            let a = eval_row(low, batch, row, ctx)?;
            let b = eval_row(high, batch, row, ctx)?;
            let ge = cmp_sql(&x, &a).map(|o| !o.is_lt());
            let le = cmp_sql(&x, &b).map(|o| !o.is_gt());
            Ok(match sql_and(ge, le) {
                None => Val::Null,
                Some(res) => Val::Bool(if *negated { !res } else { res }),
            })
        }
        BoundExpr::Like {
            expr: inner,
            pattern,
            escape,
            case_insensitive,
            negated,
        } => {
            let s = eval_row(inner, batch, row, ctx)?;
            let p = eval_row(pattern, batch, row, ctx)?;
            if s.is_null() || p.is_null() {
                return Ok(Val::Null);
            }
            let matched = like_match(
                &val_to_string(&s),
                &val_to_string(&p),
                *escape,
                *case_insensitive,
            )?;
            Ok(Val::Bool(if *negated { !matched } else { matched }))
        }
        BoundExpr::Case {
            operand,
            when_then,
            else_expr,
            ty,
        } => eval_case_row(
            operand.as_deref(),
            when_then,
            else_expr.as_deref(),
            ty,
            batch,
            row,
            ctx,
        ),
        BoundExpr::Func { name, args, ty } => {
            if name == "typeof" {
                let t = args
                    .first()
                    .map(BoundExpr::data_type)
                    .unwrap_or(DataType::Null);
                return Ok(Val::Str(crate::render::type_name(&t)));
            }
            if matches!(name.as_str(), "coalesce" | "ifnull" | "nvl") {
                return eval_coalesce_row(args, ty, batch, row, ctx);
            }
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(eval_row(a, batch, row, ctx)?);
            }
            eval_func(name, &vals, ty, ctx)
        }
        BoundExpr::Index {
            expr: inner, index, ..
        } => {
            let base = eval_row(inner, batch, row, ctx)?;
            match index {
                IndexKey::Field(fname) => Ok(match base {
                    Val::Struct(items, _) => items
                        .into_iter()
                        .find(|(k, _)| k == fname)
                        .map(|(_, v)| v)
                        .unwrap_or(Val::Null),
                    Val::Map(entries, _) => {
                        let key = Val::Str(fname.clone());
                        entries
                            .into_iter()
                            .find(|(k, _)| val_total_eq(k, &key))
                            .map(|(_, v)| v)
                            .unwrap_or(Val::Null)
                    }
                    _ => Val::Null,
                }),
                IndexKey::Pos(pos_expr) => {
                    let p = eval_row(pos_expr, batch, row, ctx)?;
                    Ok(match (&base, p.as_i64()) {
                        (Val::List(arr), Some(idx)) => list_index_1based(arr, idx),
                        (Val::Map(entries, _), _) if !p.is_null() => entries
                            .iter()
                            .find(|(k, _)| val_total_eq(k, &p))
                            .map(|(_, val)| val.clone())
                            .unwrap_or(Val::Null),
                        _ => Val::Null,
                    })
                }
                IndexKey::Slice(lo_e, hi_e) => {
                    let s = match lo_e {
                        Some(e) => eval_row(e, batch, row, ctx)?.as_i64(),
                        None => None,
                    };
                    let e = match hi_e {
                        Some(e) => eval_row(e, batch, row, ctx)?.as_i64(),
                        None => None,
                    };
                    Ok(match base {
                        Val::List(arr) => Val::List(slice_list(&arr, s, e)),
                        _ => Val::Null,
                    })
                }
            }
        }
    }
}

fn eval_scalar_subquery(id: usize, plan: &Plan, ctx: &EvalCtx) -> Result<Val, EngineError> {
    if let Ok(guard) = ctx.cache.lock()
        && let Some(v) = guard.scalar_subqueries.get(&id)
    {
        return Ok(v.clone());
    }
    let iter = crate::sql::exec::execute_plan_with_ctx(plan.clone(), ctx.clone())?;
    let mut found: Option<Val> = None;
    for batch in iter {
        let batch = batch?;
        if batch.num_rows() == 0 {
            continue;
        }
        if batch.num_rows() > 1 || found.is_some() {
            return Err(EngineError::Execution(
                "Scalar subquery returned more than one row".into(),
            ));
        }
        if batch.num_columns() != 1 {
            return Err(EngineError::Execution(
                "Scalar subquery must return exactly one column".into(),
            ));
        }
        found = Some(array_get(batch.column(0).as_ref(), 0));
    }
    let val = found.unwrap_or(Val::Null);
    if let Ok(mut guard) = ctx.cache.lock() {
        guard.scalar_subqueries.insert(id, val.clone());
    }
    Ok(val)
}

fn eval_exists_subquery(id: usize, plan: &Plan, ctx: &EvalCtx) -> Result<bool, EngineError> {
    if let Ok(guard) = ctx.cache.lock()
        && let Some(&b) = guard.exists_subqueries.get(&id)
    {
        return Ok(b);
    }
    let iter = crate::sql::exec::execute_plan_with_ctx(plan.clone(), ctx.clone())?;
    let mut exists = false;
    for batch in iter {
        if batch?.num_rows() > 0 {
            exists = true;
            break;
        }
    }
    if let Ok(mut guard) = ctx.cache.lock() {
        guard.exists_subqueries.insert(id, exists);
    }
    Ok(exists)
}

fn eval_in_subquery_set(
    id: usize,
    plan: &Plan,
    ctx: &EvalCtx,
) -> Result<(Arc<HashSet<KeyVal>>, bool), EngineError> {
    if let Ok(guard) = ctx.cache.lock()
        && let Some((set, has_null, _)) = guard.in_subqueries.get(&id)
    {
        return Ok((Arc::clone(set), *has_null));
    }
    let iter = crate::sql::exec::execute_plan_with_ctx(plan.clone(), ctx.clone())?;
    let mut set = HashSet::new();
    let mut has_null = false;
    let mut res = Reservation::new(Arc::clone(&ctx.pool));
    for batch in iter {
        let batch = batch?;
        if batch.num_columns() != 1 {
            return Err(EngineError::Execution(
                "IN subquery must return exactly one column".into(),
            ));
        }
        let col = batch.column(0);
        for i in 0..batch.num_rows() {
            let v = array_get(col.as_ref(), i);
            if v.is_null() {
                has_null = true;
            } else {
                let bytes = v.approx_bytes();
                if set.insert(KeyVal(v)) {
                    res.grow(bytes)?;
                }
            }
        }
    }
    let set = Arc::new(set);
    if let Ok(mut guard) = ctx.cache.lock() {
        guard
            .in_subqueries
            .insert(id, (Arc::clone(&set), has_null, res));
    }
    Ok((set, has_null))
}

fn eval_in_set(v: &Val, set: &HashSet<KeyVal>, has_null: bool, negated: bool) -> Val {
    // SQL standard: `NULL IN (empty)` is FALSE and `NULL NOT IN (empty)` is TRUE.
    if set.is_empty() && !has_null {
        return Val::Bool(negated);
    }
    if v.is_null() {
        return Val::Null;
    }
    let found = set.contains(&KeyVal(v.clone()));
    if found {
        Val::Bool(!negated)
    } else if has_null {
        Val::Null
    } else {
        Val::Bool(negated)
    }
}

fn eval_in_slice(v: &Val, items: &[Val], negated: bool) -> Val {
    if items.is_empty() {
        return Val::Bool(negated);
    }
    if v.is_null() {
        return Val::Null;
    }
    let mut has_null = false;
    for item in items {
        if item.is_null() {
            has_null = true;
        } else if val_total_eq(v, item) {
            return Val::Bool(!negated);
        }
    }
    if has_null {
        Val::Null
    } else {
        Val::Bool(negated)
    }
}

fn sql_and(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn sql_or(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

fn eval_unary(op: UnOp, v: &Val, ty: &DataType) -> Result<Val, EngineError> {
    if v.is_null() {
        return Ok(Val::Null);
    }
    match op {
        UnOp::Not => {
            let b = v
                .as_bool()
                .ok_or_else(|| EngineError::Execution("NOT expects a boolean".into()))?;
            Ok(Val::Bool(!b))
        }
        UnOp::Neg => match v {
            Val::I8(x) => x
                .checked_neg()
                .map(Val::I8)
                .ok_or_else(|| EngineError::Execution(format!("Overflow happened on: -{x}"))),
            Val::I16(x) => x
                .checked_neg()
                .map(Val::I16)
                .ok_or_else(|| EngineError::Execution(format!("Overflow happened on: -{x}"))),
            Val::I32(x) => x
                .checked_neg()
                .map(Val::I32)
                .ok_or_else(|| EngineError::Execution(format!("Overflow happened on: -{x}"))),
            Val::I64(x) => x
                .checked_neg()
                .map(Val::I64)
                .ok_or_else(|| EngineError::Execution(format!("Overflow happened on: -{x}"))),
            Val::U8(x) => cast_val(&Val::I64(-i64::from(*x)), ty, false),
            Val::U16(x) => cast_val(&Val::I64(-i64::from(*x)), ty, false),
            Val::U32(x) => cast_val(&Val::I64(-i64::from(*x)), ty, false),
            Val::U64(x) => cast_val(&Val::Decimal128(-i128::from(*x), 20, 0), ty, false),
            Val::F32(x) => Ok(Val::F32(-x)),
            Val::F64(x) => Ok(Val::F64(-x)),
            Val::Decimal128(x, p, s) => x
                .checked_neg()
                .map(|n| Val::Decimal128(n, *p, *s))
                .ok_or_else(|| EngineError::Execution("Overflow happened on negation".into())),
            Val::Interval(iv) => Ok(Val::Interval(crate::sql::value::IntervalVal {
                months: iv.months.checked_neg().ok_or_else(|| {
                    EngineError::Execution("Overflow happened on negation".into())
                })?,
                days: iv.days.checked_neg().ok_or_else(|| {
                    EngineError::Execution("Overflow happened on negation".into())
                })?,
                nanos: iv.nanos.checked_neg().ok_or_else(|| {
                    EngineError::Execution("Overflow happened on negation".into())
                })?,
            })),
            _ => Err(EngineError::Execution(format!(
                "Cannot negate value of type {}",
                v.data_type()
            ))),
        },
    }
}

fn eval_binary(l: &Val, op: BinOp, r: &Val, ty: &DataType) -> Result<Val, EngineError> {
    match op {
        BinOp::And => return Ok(sql_and(l.as_bool(), r.as_bool()).map_or(Val::Null, Val::Bool)),
        BinOp::Or => return Ok(sql_or(l.as_bool(), r.as_bool()).map_or(Val::Null, Val::Bool)),
        _ => {}
    }
    if l.is_null() || r.is_null() {
        return Ok(Val::Null);
    }
    match op {
        BinOp::Concat => Ok(Val::Str(format!(
            "{}{}",
            val_to_string(l),
            val_to_string(r)
        ))),
        BinOp::Eq => Ok(Val::Bool(val_total_eq(l, r))),
        BinOp::Neq => Ok(Val::Bool(!val_total_eq(l, r))),
        BinOp::Lt => Ok(Val::Bool(cmp_sql(l, r).is_some_and(|o| o.is_lt()))),
        BinOp::Lte => Ok(Val::Bool(cmp_sql(l, r).is_some_and(|o| !o.is_gt()))),
        BinOp::Gt => Ok(Val::Bool(cmp_sql(l, r).is_some_and(|o| o.is_gt()))),
        BinOp::Gte => Ok(Val::Bool(cmp_sql(l, r).is_some_and(|o| !o.is_lt()))),
        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => eval_arith(l, op, r, ty),
        BinOp::And | BinOp::Or => unreachable!(),
    }
}

fn eval_arith(l: &Val, op: BinOp, r: &Val, ty: &DataType) -> Result<Val, EngineError> {
    match ty {
        DataType::Int8 => {
            let (a, b) = (to_i8(l)?, to_i8(r)?);
            checked_signed_op(
                i64::from(a),
                i64::from(b),
                op,
                i64::from(i8::MIN),
                i64::from(i8::MAX),
            )
            .map(|v| Val::I8(v as i8))
        }
        DataType::Int16 => {
            let (a, b) = (to_i16(l)?, to_i16(r)?);
            checked_signed_op(
                i64::from(a),
                i64::from(b),
                op,
                i64::from(i16::MIN),
                i64::from(i16::MAX),
            )
            .map(|v| Val::I16(v as i16))
        }
        DataType::Int32 => {
            let (a, b) = (to_i32(l)?, to_i32(r)?);
            checked_signed_op(
                i64::from(a),
                i64::from(b),
                op,
                i64::from(i32::MIN),
                i64::from(i32::MAX),
            )
            .map(|v| Val::I32(v as i32))
        }
        DataType::Int64 => {
            let (a, b) = (to_i64(l)?, to_i64(r)?);
            checked_signed_op(a, b, op, i64::MIN, i64::MAX).map(Val::I64)
        }
        DataType::UInt8 => {
            let (a, b) = (to_u64(l)?, to_u64(r)?);
            checked_unsigned_op(a, b, op, u64::from(u8::MAX)).map(|v| Val::U8(v as u8))
        }
        DataType::UInt16 => {
            let (a, b) = (to_u64(l)?, to_u64(r)?);
            checked_unsigned_op(a, b, op, u64::from(u16::MAX)).map(|v| Val::U16(v as u16))
        }
        DataType::UInt32 => {
            let (a, b) = (to_u64(l)?, to_u64(r)?);
            checked_unsigned_op(a, b, op, u64::from(u32::MAX)).map(|v| Val::U32(v as u32))
        }
        DataType::UInt64 => {
            let (a, b) = (to_u64(l)?, to_u64(r)?);
            checked_unsigned_op(a, b, op, u64::MAX).map(Val::U64)
        }
        DataType::Float32 => {
            let a = l.as_f64().unwrap_or(f64::NAN) as f32;
            let b = r.as_f64().unwrap_or(f64::NAN) as f32;
            Ok(Val::F32(match op {
                BinOp::Add => a + b,
                BinOp::Sub => a - b,
                BinOp::Mul => a * b,
                BinOp::Div => a / b,
                BinOp::Mod => a % b,
                _ => unreachable!(),
            }))
        }
        DataType::Float64 => {
            let a = l.as_f64().unwrap_or(f64::NAN);
            let b = r.as_f64().unwrap_or(f64::NAN);
            Ok(Val::F64(match op {
                BinOp::Add => a + b,
                BinOp::Sub => a - b,
                BinOp::Mul => a * b,
                BinOp::Div => a / b,
                BinOp::Mod => a % b,
                _ => unreachable!(),
            }))
        }
        DataType::Decimal128(p, s) => eval_decimal_arith(l, op, r, *p, *s),
        DataType::Date32 => {
            if let (Val::Date32(d), Some(n)) = (l, r.as_i128()) {
                let delta = i32::try_from(n)
                    .map_err(|_| EngineError::Execution("date arithmetic overflow".into()))?;
                let out = match op {
                    BinOp::Add => d.checked_add(delta),
                    BinOp::Sub => d.checked_sub(delta),
                    _ => None,
                }
                .ok_or_else(|| EngineError::Execution("date arithmetic overflow".into()))?;
                crate::sql::value::date32_to_naive(out)
                    .ok_or_else(|| EngineError::Execution("date arithmetic out of range".into()))?;
                return Ok(Val::Date32(out));
            }
            if let (Val::Date32(d), Val::Interval(iv)) = (l, r) {
                let (m, days) = signed_interval_md(iv, op)?;
                let nd = crate::sql::value::date32_to_naive(*d)
                    .ok_or_else(|| EngineError::Execution("invalid date".into()))?;
                let shifted = add_months_days(nd, m, days)?;
                return Ok(Val::Date32(crate::sql::value::naive_to_date32(shifted)));
            }
            Err(EngineError::Execution("unsupported date arithmetic".into()))
        }
        DataType::Timestamp(u, tz) => {
            if let (Val::Date32(d), Val::Interval(iv)) = (l, r) {
                let (m, days) = signed_interval_md(iv, op)?;
                let nanos = signed_interval_nanos(iv, op)?;
                let nd = crate::sql::value::date32_to_naive(*d)
                    .ok_or_else(|| EngineError::Execution("invalid date".into()))?;
                let shifted_d = add_months_days(nd, m, days)?;
                let base = shifted_d
                    .and_hms_opt(0, 0, 0)
                    .ok_or_else(|| EngineError::Execution("date arithmetic out of range".into()))?;
                let shifted = base
                    .checked_add_signed(chrono::Duration::nanoseconds(nanos))
                    .ok_or_else(|| {
                        EngineError::Execution("timestamp arithmetic out of range".into())
                    })?;
                return Ok(Val::Timestamp(
                    try_naive_dt_to_ts(shifted, *u)?,
                    *u,
                    tz.clone(),
                ));
            }
            if let (Val::Timestamp(t, vu, _), Val::Interval(iv)) = (l, r) {
                let (m, days) = signed_interval_md(iv, op)?;
                let nanos = signed_interval_nanos(iv, op)?;
                let dt = crate::sql::value::ts_to_naive_dt(*t, *vu)
                    .ok_or_else(|| EngineError::Execution("invalid timestamp".into()))?;
                let d = add_months_days(dt.date(), m, days)?;
                let base = d.and_time(dt.time());
                let shifted = base
                    .checked_add_signed(chrono::Duration::nanoseconds(nanos))
                    .ok_or_else(|| {
                        EngineError::Execution("timestamp arithmetic out of range".into())
                    })?;
                return Ok(Val::Timestamp(
                    try_naive_dt_to_ts(shifted, *u)?,
                    *u,
                    tz.clone(),
                ));
            }
            Err(EngineError::Execution(
                "unsupported timestamp arithmetic".into(),
            ))
        }
        _ => {
            if is_integer(&l.data_type()) && is_integer(&r.data_type()) {
                let (a, b) = (to_i64(l)?, to_i64(r)?);
                checked_signed_op(a, b, op, i64::MIN, i64::MAX).map(Val::I64)
            } else {
                Err(EngineError::Execution(format!(
                    "unsupported arithmetic on {ty}"
                )))
            }
        }
    }
}

fn signed_interval_md(
    iv: &crate::sql::value::IntervalVal,
    op: BinOp,
) -> Result<(i64, i64), EngineError> {
    if op == BinOp::Sub {
        Ok((-i64::from(iv.months), -i64::from(iv.days)))
    } else if op == BinOp::Add {
        Ok((i64::from(iv.months), i64::from(iv.days)))
    } else {
        Err(EngineError::Execution(
            "unsupported interval operation".into(),
        ))
    }
}

fn signed_interval_nanos(
    iv: &crate::sql::value::IntervalVal,
    op: BinOp,
) -> Result<i64, EngineError> {
    if op == BinOp::Sub {
        iv.nanos
            .checked_neg()
            .ok_or_else(|| EngineError::Execution("interval arithmetic overflow".into()))
    } else if op == BinOp::Add {
        Ok(iv.nanos)
    } else {
        Err(EngineError::Execution(
            "unsupported interval operation".into(),
        ))
    }
}

fn add_months_days(
    d: chrono::NaiveDate,
    months: i64,
    days: i64,
) -> Result<chrono::NaiveDate, EngineError> {
    use chrono::Datelike;
    let total_m = i64::from(d.year())
        .checked_mul(12)
        .and_then(|x| x.checked_add(i64::from(d.month()) - 1))
        .and_then(|x| x.checked_add(months))
        .ok_or_else(|| EngineError::Execution("date arithmetic out of range".into()))?;
    let ny = i32::try_from(total_m.div_euclid(12))
        .map_err(|_| EngineError::Execution("date arithmetic out of range".into()))?;
    let nm = (total_m.rem_euclid(12) + 1) as u32;
    let mut day = d.day();
    let shifted = loop {
        if let Some(nd) = chrono::NaiveDate::from_ymd_opt(ny, nm, day) {
            break nd;
        }
        day = day.saturating_sub(1);
        if day == 0 {
            return Err(EngineError::Execution(
                "date arithmetic out of range".into(),
            ));
        }
    };
    let dur = chrono::Duration::try_days(days)
        .ok_or_else(|| EngineError::Execution("date arithmetic out of range".into()))?;
    shifted
        .checked_add_signed(dur)
        .ok_or_else(|| EngineError::Execution("date arithmetic out of range".into()))
}

fn to_i8(v: &Val) -> Result<i8, EngineError> {
    match cast_val(v, &DataType::Int8, false)? {
        Val::I8(n) => Ok(n),
        _ => Err(EngineError::Execution("expected Int8".into())),
    }
}

fn to_i16(v: &Val) -> Result<i16, EngineError> {
    match cast_val(v, &DataType::Int16, false)? {
        Val::I16(n) => Ok(n),
        _ => Err(EngineError::Execution("expected Int16".into())),
    }
}

fn to_i32(v: &Val) -> Result<i32, EngineError> {
    match cast_val(v, &DataType::Int32, false)? {
        Val::I32(n) => Ok(n),
        _ => Err(EngineError::Execution("expected Int32".into())),
    }
}

fn to_i64(v: &Val) -> Result<i64, EngineError> {
    match cast_val(v, &DataType::Int64, false)? {
        Val::I64(n) => Ok(n),
        _ => Err(EngineError::Execution("expected Int64".into())),
    }
}

fn to_u64(v: &Val) -> Result<u64, EngineError> {
    match cast_val(v, &DataType::UInt64, false)? {
        Val::U64(n) => Ok(n),
        _ => Err(EngineError::Execution("expected UInt64".into())),
    }
}

fn checked_signed_op(a: i64, b: i64, op: BinOp, min: i64, max: i64) -> Result<i64, EngineError> {
    let sym = match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Mod => "%",
        _ => unreachable!(),
    };
    if matches!(op, BinOp::Div | BinOp::Mod) && b == 0 {
        return Err(EngineError::Execution("Divide by zero error".into()));
    }
    let res = match op {
        BinOp::Add => a.checked_add(b),
        BinOp::Sub => a.checked_sub(b),
        BinOp::Mul => a.checked_mul(b),
        BinOp::Div => a.checked_div(b),
        BinOp::Mod => a.checked_rem(b),
        _ => unreachable!(),
    };
    match res {
        Some(v) if v >= min && v <= max => Ok(v),
        _ => Err(EngineError::Execution(format!(
            "Overflow happened on: {a} {sym} {b}"
        ))),
    }
}

fn checked_unsigned_op(a: u64, b: u64, op: BinOp, max: u64) -> Result<u64, EngineError> {
    let sym = match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Mod => "%",
        _ => unreachable!(),
    };
    if matches!(op, BinOp::Div | BinOp::Mod) && b == 0 {
        return Err(EngineError::Execution("Divide by zero error".into()));
    }
    let res = match op {
        BinOp::Add => a.checked_add(b),
        BinOp::Sub => a.checked_sub(b),
        BinOp::Mul => a.checked_mul(b),
        BinOp::Div => a.checked_div(b),
        BinOp::Mod => a.checked_rem(b),
        _ => unreachable!(),
    };
    match res {
        Some(v) if v <= max => Ok(v),
        _ => Err(EngineError::Execution(format!(
            "Overflow happened on: {a} {sym} {b}"
        ))),
    }
}

fn val_to_raw_decimal(v: &Val) -> Result<(i128, i8), EngineError> {
    match v {
        Val::Decimal128(d, _, s) => Ok((*d, *s)),
        _ if v.as_i128().is_some() => Ok((v.as_i128().unwrap(), 0)),
        _ => match cast_val(v, &DataType::Decimal128(38, 0), false)? {
            Val::Decimal128(d, _, s) => Ok((d, s)),
            _ => Err(EngineError::Execution("expected decimal value".into())),
        },
    }
}

fn scale_i128(v: i128, from_s: i16, to_s: i16) -> Result<i128, EngineError> {
    if from_s == to_s {
        return Ok(v);
    }
    let diff = u32::from(from_s.abs_diff(to_s));
    if to_s > from_s {
        let mul = decimal_pow10(diff)
            .ok_or_else(|| EngineError::Execution("Overflow happened on decimal scaling".into()))?;
        v.checked_mul(mul)
            .ok_or_else(|| EngineError::Execution("Overflow happened on decimal scaling".into()))
    } else {
        match decimal_pow10(diff) {
            Some(div) => Ok(v / div),
            None => Ok(0),
        }
    }
}

fn eval_decimal_arith(l: &Val, op: BinOp, r: &Val, p: u8, s: i8) -> Result<Val, EngineError> {
    let (lv, ls) = val_to_raw_decimal(l)?;
    let (rv, rs) = val_to_raw_decimal(r)?;
    let (ls16, rs16, s16) = (i16::from(ls), i16::from(rs), i16::from(s));
    let raw = match op {
        BinOp::Add => {
            let a = scale_i128(lv, ls16, s16)?;
            let b = scale_i128(rv, rs16, s16)?;
            a.checked_add(b).ok_or_else(|| {
                EngineError::Execution("Overflow happened on decimal addition".into())
            })?
        }
        BinOp::Sub => {
            let a = scale_i128(lv, ls16, s16)?;
            let b = scale_i128(rv, rs16, s16)?;
            a.checked_sub(b).ok_or_else(|| {
                EngineError::Execution("Overflow happened on decimal subtraction".into())
            })?
        }
        BinOp::Mul => {
            let prod = lv.checked_mul(rv).ok_or_else(|| {
                EngineError::Execution("Overflow happened on decimal multiplication".into())
            })?;
            scale_i128(prod, ls16 + rs16, s16)?
        }
        BinOp::Div => {
            if rv == 0 {
                return Err(EngineError::Execution("Divide by zero error".into()));
            }
            let num = scale_i128(lv, ls16, s16 + rs16)?;
            num.checked_div(rv).ok_or_else(|| {
                EngineError::Execution("Overflow happened on decimal division".into())
            })?
        }
        BinOp::Mod => {
            if rv == 0 {
                return Err(EngineError::Execution("Divide by zero error".into()));
            }
            let a = scale_i128(lv, ls16, s16)?;
            let b = scale_i128(rv, rs16, s16)?;
            a.checked_rem(b).ok_or_else(|| {
                EngineError::Execution("Overflow happened on decimal remainder".into())
            })?
        }
        _ => unreachable!(),
    };
    let checked = check_decimal_precision(raw, p, s)?;
    Ok(Val::Decimal128(checked, p, s))
}

/// SQL `LIKE` / `ILIKE` matcher (`%` = any sequence, `_` = any single char).
/// Tokenizes escapes BEFORE case folding and rejects a dangling trailing escape char.
pub fn like_match(
    text: &str,
    pattern: &str,
    escape: Option<char>,
    ci: bool,
) -> Result<bool, EngineError> {
    let t: Vec<char> = if ci {
        text.to_lowercase().chars().collect()
    } else {
        text.chars().collect()
    };
    let p_raw: Vec<char> = pattern.chars().collect();
    #[derive(Clone, Copy)]
    enum Tok {
        AnySeq,
        AnyOne,
        Lit(char),
    }
    let mut pat = Vec::with_capacity(p_raw.len());
    let mut i = 0;
    while i < p_raw.len() {
        let c = p_raw[i];
        if Some(c) == escape {
            if i + 1 >= p_raw.len() {
                return Err(EngineError::Execution(
                    "LIKE pattern must not end with escape character".into(),
                ));
            }
            let escaped = p_raw[i + 1];
            if ci {
                for lc in escaped.to_lowercase() {
                    pat.push(Tok::Lit(lc));
                }
            } else {
                pat.push(Tok::Lit(escaped));
            }
            i += 2;
        } else if c == '%' {
            if !matches!(pat.last(), Some(Tok::AnySeq)) {
                pat.push(Tok::AnySeq);
            }
            i += 1;
        } else if c == '_' {
            pat.push(Tok::AnyOne);
            i += 1;
        } else {
            if ci {
                for lc in c.to_lowercase() {
                    pat.push(Tok::Lit(lc));
                }
            } else {
                pat.push(Tok::Lit(c));
            }
            i += 1;
        }
    }
    // Iterative backtracking matcher (O(N*M) worst-case, zero recursion stack risk).
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;
    while ti < t.len() {
        if pi < pat.len() {
            match pat[pi] {
                Tok::AnySeq => {
                    star_pi = Some(pi);
                    star_ti = ti;
                    pi += 1;
                    continue;
                }
                Tok::AnyOne => {
                    ti += 1;
                    pi += 1;
                    continue;
                }
                Tok::Lit(c) if c == t[ti] => {
                    ti += 1;
                    pi += 1;
                    continue;
                }
                _ => {}
            }
        }
        if let Some(sp) = star_pi {
            star_ti += 1;
            ti = star_ti;
            pi = sp + 1;
        } else {
            return Ok(false);
        }
    }
    while pi < pat.len() && matches!(pat[pi], Tok::AnySeq) {
        pi += 1;
    }
    Ok(pi == pat.len())
}
