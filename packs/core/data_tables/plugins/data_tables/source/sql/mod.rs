//! Slim pure-Rust synchronous SQL engine: validation, case-preserving binding,
//! vectorized/row evaluation, streaming execution, and explicit memory accounting.
pub mod agg;
pub mod bind;
pub mod exec;
pub mod expr;
pub mod functions;
pub mod memory;
pub mod validate;
pub mod value;
pub mod window;

use std::sync::Arc;

use arrow_schema::{DataType, Field, Schema, SchemaRef};

use crate::Res;
use crate::catalog::Catalog;
use crate::engine::{BatchIter, EngineError, Order, Prepared, explain};
use crate::table::TableSource;
use value::{Val, sortable};

/// Supported `EXPLAIN` output formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExplainFormat {
    Indent,
    PgJson,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinKind {
    Inner,
    Left,
    Right,
    Full,
    Cross,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetOpKind {
    UnionAll,
    UnionDistinct,
    Intersect,
    IntersectAll,
    Except,
    ExceptAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Concat,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    And,
    Or,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Clone)]
pub enum IndexKey {
    Field(String),
    Pos(Box<BoundExpr>),
    Slice(Option<Box<BoundExpr>>, Option<Box<BoundExpr>>),
}

/// Bound, typed SQL expression referencing input columns by ordinal index.
#[derive(Clone)]
pub enum BoundExpr {
    Col(usize, DataType),
    Lit(Val, DataType),
    Binary {
        left: Box<BoundExpr>,
        op: BinOp,
        right: Box<BoundExpr>,
        ty: DataType,
    },
    Unary {
        op: UnOp,
        expr: Box<BoundExpr>,
        ty: DataType,
    },
    Cast {
        expr: Box<BoundExpr>,
        ty: DataType,
        try_cast: bool,
    },
    IsNull {
        expr: Box<BoundExpr>,
        negated: bool,
    },
    IsBool {
        expr: Box<BoundExpr>,
        target: bool,
        negated: bool,
    },
    IsDistinct {
        left: Box<BoundExpr>,
        right: Box<BoundExpr>,
        negated: bool,
    },
    Between {
        expr: Box<BoundExpr>,
        low: Box<BoundExpr>,
        high: Box<BoundExpr>,
        negated: bool,
    },
    InList {
        expr: Box<BoundExpr>,
        list: Vec<BoundExpr>,
        negated: bool,
    },
    Like {
        expr: Box<BoundExpr>,
        pattern: Box<BoundExpr>,
        escape: Option<char>,
        case_insensitive: bool,
        negated: bool,
    },
    Case {
        operand: Option<Box<BoundExpr>>,
        when_then: Vec<(BoundExpr, BoundExpr)>,
        else_expr: Option<Box<BoundExpr>>,
        ty: DataType,
    },
    Func {
        name: String,
        args: Vec<BoundExpr>,
        ty: DataType,
    },
    Index {
        expr: Box<BoundExpr>,
        index: IndexKey,
        ty: DataType,
    },
    ScalarSubquery {
        id: usize,
        plan: Box<Plan>,
        ty: DataType,
    },
    InSubquery {
        id: usize,
        expr: Box<BoundExpr>,
        plan: Box<Plan>,
        negated: bool,
    },
    Exists {
        id: usize,
        plan: Box<Plan>,
        negated: bool,
    },
}

impl BoundExpr {
    pub fn data_type(&self) -> DataType {
        match self {
            Self::Col(_, t)
            | Self::Lit(_, t)
            | Self::Binary { ty: t, .. }
            | Self::Unary { ty: t, .. }
            | Self::Cast { ty: t, .. }
            | Self::Case { ty: t, .. }
            | Self::Func { ty: t, .. }
            | Self::Index { ty: t, .. }
            | Self::ScalarSubquery { ty: t, .. } => t.clone(),
            Self::IsNull { .. }
            | Self::IsBool { .. }
            | Self::IsDistinct { .. }
            | Self::Between { .. }
            | Self::InList { .. }
            | Self::Like { .. }
            | Self::InSubquery { .. }
            | Self::Exists { .. } => DataType::Boolean,
        }
    }

    pub fn has_scalar_subquery(&self) -> bool {
        match self {
            Self::ScalarSubquery { .. } => true,
            Self::Binary { left, right, .. } | Self::IsDistinct { left, right, .. } => {
                left.has_scalar_subquery() || right.has_scalar_subquery()
            }
            Self::Unary { expr, .. }
            | Self::Cast { expr, .. }
            | Self::IsNull { expr, .. }
            | Self::IsBool { expr, .. }
            | Self::InSubquery { expr, .. } => expr.has_scalar_subquery(),
            Self::Between {
                expr, low, high, ..
            } => {
                expr.has_scalar_subquery()
                    || low.has_scalar_subquery()
                    || high.has_scalar_subquery()
            }
            Self::InList { expr, list, .. } => {
                expr.has_scalar_subquery() || list.iter().any(Self::has_scalar_subquery)
            }
            Self::Like { expr, pattern, .. } => {
                expr.has_scalar_subquery() || pattern.has_scalar_subquery()
            }
            Self::Case {
                operand,
                when_then,
                else_expr,
                ..
            } => {
                operand.as_deref().is_some_and(Self::has_scalar_subquery)
                    || when_then
                        .iter()
                        .any(|(w, t)| w.has_scalar_subquery() || t.has_scalar_subquery())
                    || else_expr.as_deref().is_some_and(Self::has_scalar_subquery)
            }
            Self::Func { args, .. } => args.iter().any(Self::has_scalar_subquery),
            Self::Index { expr, index, .. } => {
                expr.has_scalar_subquery()
                    || match index {
                        IndexKey::Field(_) => false,
                        IndexKey::Pos(e) => e.has_scalar_subquery(),
                        IndexKey::Slice(a, b) => {
                            a.as_deref().is_some_and(Self::has_scalar_subquery)
                                || b.as_deref().is_some_and(Self::has_scalar_subquery)
                        }
                    }
            }
            Self::Col(..) | Self::Lit(..) | Self::Exists { .. } => false,
        }
    }
}

#[derive(Clone)]
pub struct SortKey {
    pub expr: BoundExpr,
    pub desc: bool,
    pub nulls_first: bool,
}

#[derive(Clone)]
pub struct AggSpec {
    pub name: String,
    pub args: Vec<BoundExpr>,
    pub distinct: bool,
    pub filter: Option<BoundExpr>,
    pub order_by: Vec<SortKey>,
    pub return_type: DataType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameUnits {
    Rows,
    Range,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameBound {
    UnboundedPreceding,
    Preceding(u64),
    CurrentRow,
    Following(u64),
    UnboundedFollowing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowFrame {
    pub units: FrameUnits,
    pub start: FrameBound,
    pub end: FrameBound,
}

#[derive(Clone)]
pub struct WindowSpec {
    pub func_name: String,
    pub args: Vec<BoundExpr>,
    pub partition_by: Vec<BoundExpr>,
    pub order_by: Vec<SortKey>,
    pub frame: WindowFrame,
    pub filter: Option<BoundExpr>,
    pub return_type: DataType,
}

/// Bound physical/logical query plan.
#[derive(Clone)]
pub enum Plan {
    Scan {
        table: String,
        source: Arc<dyn TableSource>,
        /// Projected column indices (sorted unique when pushed down, or `None` for all).
        projection: Option<Vec<usize>>,
        /// Output schema after projection.
        schema: SchemaRef,
    },
    Empty {
        rows: usize,
        schema: SchemaRef,
    },
    Values {
        rows: Vec<Vec<BoundExpr>>,
        schema: SchemaRef,
    },
    Filter {
        input: Box<Plan>,
        predicate: BoundExpr,
    },
    Project {
        input: Box<Plan>,
        exprs: Vec<BoundExpr>,
        schema: SchemaRef,
    },
    Unnest {
        input: Box<Plan>,
        /// Column indices in `input` to unnest (one or more list columns).
        unnest_cols: Vec<usize>,
        schema: SchemaRef,
    },
    Limit {
        input: Box<Plan>,
        offset: usize,
        limit: Option<usize>,
    },
    Sort {
        input: Box<Plan>,
        keys: Vec<SortKey>,
    },
    Distinct {
        input: Box<Plan>,
    },
    Aggregate {
        input: Box<Plan>,
        group_by: Vec<BoundExpr>,
        aggs: Vec<AggSpec>,
        schema: SchemaRef,
    },
    Window {
        input: Box<Plan>,
        windows: Vec<WindowSpec>,
        schema: SchemaRef,
    },
    Join {
        left: Box<Plan>,
        right: Box<Plan>,
        kind: JoinKind,
        on: Vec<(BoundExpr, BoundExpr)>,
        filter: Option<BoundExpr>,
        schema: SchemaRef,
    },
    SetOp {
        kind: SetOpKind,
        inputs: Vec<Plan>,
        schema: SchemaRef,
    },
    Explain {
        input: Box<Plan>,
        analyze: bool,
        verbose: bool,
        format: ExplainFormat,
    },
}

impl Plan {
    pub fn schema(&self) -> SchemaRef {
        match self {
            Self::Scan { schema, .. }
            | Self::Empty { schema, .. }
            | Self::Values { schema, .. }
            | Self::Project { schema, .. }
            | Self::Unnest { schema, .. }
            | Self::Aggregate { schema, .. }
            | Self::Window { schema, .. }
            | Self::Join { schema, .. }
            | Self::SetOp { schema, .. } => Arc::clone(schema),
            Self::Filter { input, .. }
            | Self::Limit { input, .. }
            | Self::Sort { input, .. }
            | Self::Distinct { input } => input.schema(),
            Self::Explain { .. } => explain_schema(),
        }
    }

    pub fn max_rows(&self) -> Option<usize> {
        match self {
            Self::Empty { rows, .. } => Some(*rows),
            Self::Values { rows, .. } => Some(rows.len()),
            Self::Limit { input, limit, .. } => match (input.max_rows(), *limit) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            },
            Self::Aggregate { group_by, .. } if group_by.is_empty() => Some(1),
            Self::Project { input, .. }
            | Self::Filter { input, .. }
            | Self::Sort { input, .. }
            | Self::Distinct { input } => input.max_rows(),
            _ => None,
        }
    }
}

pub fn explain_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("plan_type", DataType::Utf8, false),
        Field::new("plan", DataType::Utf8, false),
    ]))
}

/// Parses, validates, binds, and applies the deterministic ordering rule.
pub fn prepare(catalog: &Arc<Catalog>, sql_text: &str) -> Res<Prepared> {
    let stmt = validate::parse_and_validate(sql_text)?;
    let plan = bind::bind_statement(catalog, &stmt).map_err(|e| explain(&e))?;
    Ok(apply_order(plan))
}

/// Starts executing a bound plan as a synchronous pull iterator.
pub fn execute(
    catalog: &Arc<Catalog>,
    plan: Plan,
    pool_bytes: usize,
) -> Result<BatchIter, EngineError> {
    let pool = memory::MemoryPool::new(pool_bytes);
    exec::execute_plan(catalog, plan, pool)
}

fn user_sorted(p: &Plan) -> bool {
    match p {
        Plan::Sort { .. } => true,
        Plan::Project { input, .. } | Plan::Limit { input, .. } => user_sorted(input),
        _ => false,
    }
}

fn file_order(p: &Plan) -> bool {
    match p {
        Plan::Scan { .. } | Plan::Empty { .. } | Plan::Values { .. } => true,
        Plan::Project { input, .. } | Plan::Filter { input, .. } | Plan::Limit { input, .. } => {
            file_order(input)
        }
        _ => false,
    }
}

/// Applies the plugin's documented deterministic ordering rule.
fn apply_order(plan: Plan) -> Prepared {
    if matches!(plan, Plan::Explain { .. }) {
        return Prepared {
            plan,
            order: Order::File,
        };
    }
    if user_sorted(&plan) {
        return Prepared {
            plan,
            order: Order::Query,
        };
    }
    if file_order(&plan) {
        return Prepared {
            plan,
            order: Order::File,
        };
    }
    let schema = plan.schema();
    let keys: Vec<SortKey> = schema
        .fields()
        .iter()
        .enumerate()
        .filter(|(_, f)| sortable(f.data_type()))
        .map(|(i, f)| SortKey {
            expr: BoundExpr::Col(i, f.data_type().clone()),
            desc: false,
            nulls_first: false,
        })
        .collect();
    if keys.is_empty() {
        let order = if plan.max_rows().is_some_and(|n| n <= 1) {
            Order::File
        } else {
            Order::None
        };
        return Prepared { plan, order };
    }
    Prepared {
        plan: Plan::Sort {
            input: Box::new(plan),
            keys,
        },
        order: Order::Columns,
    }
}

#[cfg(test)]
mod hardening_tests {
    use serde_json::json;

    use crate::catalog::Catalog;
    use crate::engine::EngineError;
    use crate::testkit::{Dir, query};

    fn ok_rows(d: &Dir, sql: &str) -> serde_json::Value {
        query(d, sql).unwrap_or_else(|e| panic!("{sql}: {e}"))["rows"].clone()
    }

    fn err(d: &Dir, sql: &str) -> String {
        query(d, sql)
            .err()
            .unwrap_or_else(|| panic!("expected error for: {sql}"))
    }

    #[test]
    fn comparisons_coerce_types_and_arrays_compare_elementwise() {
        let d = Dir::new();
        d.put("ev.csv", "d,n\n2024-01-15,1\n2024-02-20,2\n");
        assert_eq!(
            ok_rows(&d, "SELECT n FROM ev WHERE d = '2024-01-15'"),
            json!([[1]])
        );
        assert_eq!(
            ok_rows(
                &d,
                "SELECT 1 IN (1.0), ARRAY[1, 2] = ARRAY[1, 3], ARRAY[1, 2] = ARRAY[1, 2]"
            ),
            json!([[true, false, true]])
        );
        // Mismatched incompatible comparison is rejected rather than silently returning true.
        assert!(err(&d, "SELECT ARRAY[1] = 1").contains("Cannot compare"));
    }

    #[test]
    fn null_array_is_null_and_empty_in_list_follow_sql_semantics() {
        let d = Dir::new();
        assert_eq!(
            ok_rows(
                &d,
                "SELECT x IS NULL, x IS NOT NULL FROM (VALUES (NULL)) AS t(x)"
            ),
            json!([[true, false]])
        );
        assert_eq!(
            ok_rows(
                &d,
                "SELECT NULL IN (SELECT 1 WHERE false), NULL NOT IN (SELECT 1 WHERE false)"
            ),
            json!([[false, true]])
        );
    }

    #[test]
    fn short_circuiting_case_coalesce_and_filter_avoid_errors_on_untaken_branches() {
        let d = Dir::new();
        d.put("t.csv", "n,d\n10,0\n10,2\n");
        assert_eq!(
            ok_rows(
                &d,
                "SELECT CASE WHEN d = 0 THEN NULL ELSE n / d END AS r FROM t ORDER BY d"
            ),
            json!([[null], [5]])
        );
        assert_eq!(ok_rows(&d, "SELECT COALESCE(5, 1 / 0)"), json!([[5]]));
        assert_eq!(
            ok_rows(&d, "SELECT n FROM t WHERE d <> 0 AND n / d > 2"),
            json!([[10]])
        );
        assert_eq!(
            ok_rows(&d, "SELECT sum(n / d) FILTER (WHERE d <> 0) FROM t"),
            json!([[5]])
        );
    }

    #[test]
    fn strict_arity_and_invalid_frames_return_clean_errors_without_panicking() {
        let d = Dir::new();
        for bad in [
            "SELECT lower()",
            "SELECT substr('abc')",
            "SELECT sum()",
            "SELECT lag() OVER ()",
            "SELECT ntile() OVER ()",
            "SELECT ntile(0) OVER () FROM (VALUES (1)) AS t(x)",
            "SELECT sum(x) OVER (ORDER BY x ROWS BETWEEN 5 FOLLOWING AND 2 PRECEDING) FROM (VALUES (1)) AS t(x)",
            "SELECT sum(x) OVER (ORDER BY x ROWS BETWEEN UNBOUNDED FOLLOWING AND CURRENT ROW) FROM (VALUES (1)) AS t(x)",
            "SELECT sum(x) OVER (ORDER BY x GROUPS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM (VALUES (1)) AS t(x)",
            "SELECT sum(x) OVER (ORDER BY x RANGE BETWEEN 1 PRECEDING AND CURRENT ROW) FROM (VALUES (1)) AS t(x)",
            "SELECT strftime(now(), '%Q')",
        ] {
            let e = err(&d, bad);
            assert!(e.starts_with("the query failed:"), "{bad}: {e}");
        }
        // Large ntile bucket count on wasm32/64-bit never truncates to 0 or panics.
        assert_eq!(
            ok_rows(
                &d,
                "SELECT ntile(4294967296) OVER (ORDER BY x) FROM (VALUES (1), (2)) AS t(x)"
            ),
            json!([[1], [2]])
        );
    }

    #[test]
    fn running_window_frames_and_percent_rank_cume_dist_match_sql_standard() {
        let d = Dir::new();
        assert_eq!(
            ok_rows(
                &d,
                "SELECT x, sum(x) OVER (ORDER BY x) AS range_s, sum(x) OVER (ORDER BY x ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS rows_s, percent_rank() OVER (ORDER BY x) AS pr, cume_dist() OVER (ORDER BY x) AS cd FROM (VALUES (10), (10), (20)) AS t(x) ORDER BY x, rows_s"
            ),
            json!([
                [10, 20, 10, 0.0, 2.0 / 3.0],
                [10, 20, 20, 0.0, 2.0 / 3.0],
                [20, 40, 40, 1.0, 1.0]
            ])
        );
    }

    #[test]
    fn sql_types_decimals_negation_and_like_escape_behave_cleanly() {
        let d = Dir::new();
        let r = query(
            &d,
            "SELECT CAST(1 AS INT8) AS v, typeof(CAST(NULL AS BIGINT)) AS t",
        )
        .unwrap();
        assert_eq!(r["columns"][0]["type"], "int64");
        assert_eq!(r["rows"], json!([[1, "int64"]]));

        for bad in [
            "SELECT CAST(1 AS DECIMAL(10, -128))",
            "SELECT CAST(1 AS DECIMAL(0, 0))",
            "SELECT CAST(1 AS DECIMAL(39, 0))",
            "SELECT -'abc'",
            "SELECT 'a' LIKE 'a!' ESCAPE '!'",
        ] {
            let e = err(&d, bad);
            assert!(e.starts_with("the query failed:"), "{bad}: {e}");
        }

        assert_eq!(
            ok_rows(
                &d,
                "SELECT -CAST(1 AS BIGINT UNSIGNED), -CAST(5 AS INT UNSIGNED)"
            ),
            json!([["-1", -5]])
        );
        assert_eq!(
            ok_rows(
                &d,
                "SELECT '100%' LIKE '100!%' ESCAPE '!', '1000' LIKE '100!%' ESCAPE '!', 'AB_C' ILIKE 'ab!_c' ESCAPE '!'"
            ),
            json!([[true, false, true]])
        );
    }

    #[test]
    fn using_join_merges_shared_column_and_scalar_functions_handle_edge_cases() {
        let d = Dir::new();
        d.put("a.csv", "id,va\n1,x\n2,y\n");
        d.put("b.csv", "id,vb\n2,p\n3,q\n");
        let r = query(&d, "SELECT * FROM a FULL JOIN b USING (id) ORDER BY id").unwrap();
        let names: Vec<&str> = r["columns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["id", "va", "vb"]);
        assert_eq!(
            r["rows"],
            json!([[1, "x", null], [2, "y", "p"], [3, null, "q"]])
        );

        assert_eq!(
            ok_rows(
                &d,
                "SELECT to_timestamp(1), mod(8, 2.5), round(1e10, 300), overlay('abcdef', 'XY', 3, 2), regexp_replace('foo123', '([a-z]+)([0-9]+)', '\\2-\\1'), regexp_split_to_array('a,b;c', '[,;]')"
            ),
            json!([[
                "1970-01-01T00:00:01",
                0.5,
                10000000000.0,
                "abXYef",
                "123-foo",
                ["a", "b", "c"]
            ]])
        );
        assert!(
            err(&d, "SELECT regexp_like('a', 'a', 'z')")
                .contains("unsupported regular expression flag")
        );
    }

    #[test]
    fn hostile_cte_blowup_unsupported_clauses_and_set_op_oom_are_rejected() {
        let d = Dir::new();
        d.put("t.csv", "a,b\n1,2\n");

        // Exponential CTE expansion hits plan-node cap cleanly.
        let mut cte = String::from("WITH c0 AS (SELECT a FROM t)");
        for i in 1..=14 {
            cte.push_str(&format!(
                ", c{i} AS (SELECT x.a FROM c{} x CROSS JOIN c{} y)",
                i - 1,
                i - 1
            ));
        }
        cte.push_str(" SELECT count(*) FROM c14");
        assert!(err(&d, &cte).contains("exceeds maximum size"));

        // Unsupported SQL clauses & out-of-range ordinals return explicit errors.
        for bad in [
            "SELECT DISTINCT ON (a) a, b FROM t",
            "SELECT TOP 1 a FROM t",
            "SELECT a FROM t QUALIFY a > 0",
            "SELECT * EXCLUDE (b) FROM t",
            "SELECT a FROM t ORDER BY 99",
            "SELECT a FROM t GROUP BY 99",
            "SELECT a FROM t UNION BY NAME SELECT a FROM t",
            "SELECT * FROM (SELECT a INTO out_tbl FROM t) AS sub",
        ] {
            let e = err(&d, bad);
            assert!(e.starts_with("the query failed:"), "{bad}: {e}");
        }

        // INTERSECT / EXCEPT enforce memory pool limits instead of discarding grow() errors.
        let cat = std::sync::Arc::new(
            Catalog::discover(Some(&d.s()), None, None, crate::csv::Options::default()).unwrap(),
        );
        let prep = super::prepare(
            &cat,
            "SELECT unnest(range(0, 5000)) AS x EXCEPT SELECT unnest(range(0, 5000)) AS x",
        )
        .unwrap();
        let iter = super::execute(&cat, prep.plan, 4096).unwrap();
        let mut hit_oom = false;
        for b in iter {
            if matches!(b, Err(EngineError::ResourcesExhausted(_))) {
                hit_oom = true;
                break;
            }
        }
        assert!(
            hit_oom,
            "expected EXCEPT to fail with ResourcesExhausted under 4 KiB pool"
        );
    }
}
