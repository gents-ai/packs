//! Case-preserving SQL binder: converts validated `sqlparser` AST into a typed
//! [`Plan`] with lazy table opening, column projection pushdown, CTEs, joins,
//! aggregates, windows, set operations, subqueries, and `EXPLAIN`.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use arrow_schema::{DataType, Field, Schema, SchemaRef, TimeUnit};
use sqlparser::ast::{
    self, AccessExpr, BinaryOperator, DateTimeField, Distinct, Expr, Function, FunctionArg,
    FunctionArgExpr, FunctionArguments, GroupByExpr, Ident, JoinConstraint, JoinOperator,
    LimitClause, ObjectNamePart, OrderByExpr, OrderByKind, Query, Select, SelectItem, SetExpr,
    SetOperator, SetQuantifier, Statement, Subscript, TableFactor, TableWithJoins, UnaryOperator,
    Value, WindowFrameBound as AstFrameBound, WindowFrameUnits as AstFrameUnits, WindowType,
};

use crate::catalog::Catalog;
use crate::engine::EngineError;
use crate::sql::agg::{infer_agg_type, is_agg_name};
use crate::sql::functions::infer_func_type;
use crate::sql::value::{
    IntervalVal, Val, check_decimal_precision, coerce_common, coerce_comparison, coerce_numeric,
    is_integer, parse_date32, parse_time64_nanos, parse_timestamp_micros,
};
use crate::sql::window::{infer_window_type, validate_frame};
use crate::sql::{
    AggSpec, BinOp, BoundExpr, ExplainFormat, FrameBound, FrameUnits, IndexKey, JoinKind, Plan,
    SetOpKind, SortKey, UnOp, WindowFrame, WindowSpec,
};

const MAX_PLAN_NODES: usize = 4_096;

#[derive(Clone, Debug)]
struct ColMeta {
    qualifier: Option<String>,
    name: String,
    ty: DataType,
}

#[derive(Clone, Debug, Default)]
struct Scope {
    cols: Vec<ColMeta>,
}

impl Scope {
    fn from_schema(qualifier: Option<String>, schema: &SchemaRef) -> Self {
        Self {
            cols: schema
                .fields()
                .iter()
                .map(|f| ColMeta {
                    qualifier: qualifier.clone(),
                    name: f.name().clone(),
                    ty: f.data_type().clone(),
                })
                .collect(),
        }
    }

    fn schema(&self) -> SchemaRef {
        Arc::new(Schema::new(
            self.cols
                .iter()
                .map(|c| Field::new(&c.name, c.ty.clone(), true))
                .collect::<Vec<_>>(),
        ))
    }

    fn resolve_unqualified(&self, name: &str) -> Result<Option<(usize, &ColMeta)>, EngineError> {
        let mut found: Option<(usize, &ColMeta)> = None;
        for (i, c) in self.cols.iter().enumerate() {
            if c.name == name {
                if found.is_some() {
                    return Err(EngineError::Plan(format!(
                        "ambiguous column reference '{name}'"
                    )));
                }
                found = Some((i, c));
            }
        }
        Ok(found)
    }

    fn resolve_qualified(
        &self,
        qual: &str,
        name: &str,
    ) -> Result<Option<(usize, &ColMeta)>, EngineError> {
        let mut found: Option<(usize, &ColMeta)> = None;
        for (i, c) in self.cols.iter().enumerate() {
            if c.qualifier.as_deref() == Some(qual) && c.name == name {
                if found.is_some() {
                    return Err(EngineError::Plan(format!(
                        "ambiguous column reference '{qual}.{name}'"
                    )));
                }
                found = Some((i, c));
            }
        }
        Ok(found)
    }
}

struct Binder<'a> {
    catalog: &'a Arc<Catalog>,
    ctes: HashMap<String, (Plan, Scope)>,
    next_subquery_id: usize,
    plan_nodes: usize,
}

/// Binds a validated `sqlparser::ast::Statement` into an optimized [`Plan`].
pub fn bind_statement(catalog: &Arc<Catalog>, stmt: &Statement) -> Result<Plan, EngineError> {
    let mut binder = Binder {
        catalog,
        ctes: HashMap::new(),
        next_subquery_id: 1,
        plan_nodes: 0,
    };
    let plan = binder.bind_stmt(stmt)?;
    Ok(push_projections(plan, None))
}

fn plan_node_count(p: &Plan) -> usize {
    let children = match p {
        Plan::Scan { .. } | Plan::Empty { .. } | Plan::Values { .. } => 0,
        Plan::Filter { input, .. }
        | Plan::Project { input, .. }
        | Plan::Unnest { input, .. }
        | Plan::Limit { input, .. }
        | Plan::Sort { input, .. }
        | Plan::Distinct { input }
        | Plan::Aggregate { input, .. }
        | Plan::Window { input, .. }
        | Plan::Explain { input, .. } => plan_node_count(input),
        Plan::Join { left, right, .. } => {
            plan_node_count(left).saturating_add(plan_node_count(right))
        }
        Plan::SetOp { inputs, .. } => inputs
            .iter()
            .fold(0usize, |acc, x| acc.saturating_add(plan_node_count(x))),
    };
    children.saturating_add(1)
}

impl<'a> Binder<'a> {
    fn bind_stmt(&mut self, stmt: &Statement) -> Result<Plan, EngineError> {
        match stmt {
            Statement::Query(q) => {
                let (plan, _) = self.bind_query(q)?;
                Ok(plan)
            }
            Statement::Explain {
                analyze,
                verbose,
                statement,
                format,
                options,
                ..
            } => {
                let mut is_analyze = *analyze;
                let mut is_verbose = *verbose;
                let mut fmt_str: Option<String> = format.as_ref().map(|f| f.to_string());
                if let Some(opts) = options {
                    for opt in opts {
                        let key = opt.name.value.to_ascii_lowercase();
                        match key.as_str() {
                            "analyze" | "analyse" => {
                                is_analyze = opt_bool(&opt.arg, true);
                            }
                            "verbose" => {
                                is_verbose = opt_bool(&opt.arg, true);
                            }
                            "format" => {
                                fmt_str = opt.arg.as_ref().map(|e| {
                                    e.to_string()
                                        .trim_matches(|c| c == '\'' || c == '"')
                                        .to_string()
                                });
                            }
                            _ => {}
                        }
                    }
                }
                let explain_fmt = match fmt_str.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    None | Some("indent") | Some("text") => ExplainFormat::Indent,
                    Some("pgjson") | Some("json") => ExplainFormat::PgJson,
                    Some(other) => {
                        return Err(EngineError::Plan(format!(
                            "EXPLAIN FORMAT {other} is not supported; use FORMAT indent or FORMAT pgjson"
                        )));
                    }
                };
                let inner = self.bind_stmt(statement)?;
                Ok(Plan::Explain {
                    input: Box::new(inner),
                    analyze: is_analyze,
                    verbose: is_verbose,
                    format: explain_fmt,
                })
            }
            _ => Err(EngineError::Plan("only SELECT queries are accepted".into())),
        }
    }

    fn alloc_subquery_id(&mut self) -> usize {
        let id = self.next_subquery_id;
        self.next_subquery_id += 1;
        id
    }

    fn charge_plan_nodes(&mut self, count: usize) -> Result<(), EngineError> {
        self.plan_nodes = self.plan_nodes.saturating_add(count);
        if self.plan_nodes > MAX_PLAN_NODES {
            return Err(EngineError::Plan(format!(
                "query plan exceeds maximum size ({MAX_PLAN_NODES} operators)"
            )));
        }
        Ok(())
    }

    fn bind_query(&mut self, q: &Query) -> Result<(Plan, Scope), EngineError> {
        if !q.locks.is_empty()
            || q.for_clause.is_some()
            || q.settings.is_some()
            || q.format_clause.is_some()
            || !q.pipe_operators.is_empty()
        {
            return Err(EngineError::Plan(
                "locking, FOR, SETTINGS, FORMAT, and pipe query clauses are not supported".into(),
            ));
        }
        let saved_ctes = self.ctes.clone();
        if let Some(with) = &q.with {
            if with.recursive {
                return Err(EngineError::Plan("recursive CTEs are not supported".into()));
            }
            let mut seen_names = HashSet::new();
            for cte in &with.cte_tables {
                let name = cte.alias.name.value.clone();
                if !seen_names.insert(name.clone()) {
                    self.ctes = saved_ctes;
                    return Err(EngineError::Plan(format!(
                        "duplicate CTE name '{name}' in WITH clause"
                    )));
                }
                let (mut plan, mut scope) = self.bind_query(&cte.query)?;
                if !cte.alias.columns.is_empty() {
                    (plan, scope) =
                        apply_column_aliases(plan, scope, &cte.alias.columns, Some(&name))?;
                } else {
                    for c in &mut scope.cols {
                        c.qualifier = Some(name.clone());
                    }
                }
                self.ctes.insert(name, (plan, scope));
            }
        }

        let result = self.bind_query_body(q);
        self.ctes = saved_ctes;
        result
    }

    fn bind_query_body(&mut self, q: &Query) -> Result<(Plan, Scope), EngineError> {
        let (mut plan, mut scope, deferred_order) = match q.body.as_ref() {
            SetExpr::Select(sel) => self.bind_select(sel, q.order_by.as_ref())?,
            SetExpr::Values(vals) => {
                let (p, s) = self.bind_values(vals)?;
                (p, s, true)
            }
            SetExpr::Query(inner) => {
                let (p, s) = self.bind_query(inner)?;
                (p, s, true)
            }
            SetExpr::SetOperation {
                op,
                set_quantifier,
                left,
                right,
            } => {
                let (p, s) = self.bind_set_op(*op, *set_quantifier, left, right)?;
                (p, s, true)
            }
            other => {
                return Err(EngineError::Plan(format!(
                    "unsupported query expression: {other}"
                )));
            }
        };

        if deferred_order && let Some(order_by) = &q.order_by {
            let keys = self.bind_order_by_on_output(order_by, &scope)?;
            if !keys.is_empty() {
                plan = Plan::Sort {
                    input: Box::new(plan),
                    keys,
                };
            }
        }

        let (limit, offset) = self.bind_limit_offset(q.limit_clause.as_ref(), q.fetch.as_ref())?;
        if limit.is_some() || offset > 0 {
            plan = Plan::Limit {
                input: Box::new(plan),
                offset,
                limit,
            };
        }
        // Refresh scope types from final plan schema
        let final_schema = plan.schema();
        for (c, f) in scope.cols.iter_mut().zip(final_schema.fields()) {
            c.name = f.name().clone();
            c.ty = f.data_type().clone();
        }
        Ok((plan, scope))
    }

    fn bind_limit_offset(
        &self,
        limit_clause: Option<&LimitClause>,
        fetch: Option<&ast::Fetch>,
    ) -> Result<(Option<usize>, usize), EngineError> {
        let mut limit = None;
        let mut offset = 0usize;
        if let Some(lc) = limit_clause {
            match lc {
                LimitClause::LimitOffset {
                    limit: lim,
                    offset: off,
                    limit_by,
                } => {
                    if !limit_by.is_empty() {
                        return Err(EngineError::Plan("LIMIT BY is not supported".into()));
                    }
                    if let Some(e) = lim {
                        limit = Some(eval_const_usize(e, "LIMIT")?);
                    }
                    if let Some(o) = off {
                        offset = eval_const_usize(&o.value, "OFFSET")?;
                    }
                }
                LimitClause::OffsetCommaLimit {
                    offset: off,
                    limit: lim,
                } => {
                    offset = eval_const_usize(off, "OFFSET")?;
                    limit = Some(eval_const_usize(lim, "LIMIT")?);
                }
            }
        }
        if let Some(f) = fetch {
            if f.with_ties || f.percent {
                return Err(EngineError::Plan(
                    "FETCH WITH TIES and FETCH PERCENT are not supported".into(),
                ));
            }
            limit = Some(match &f.quantity {
                Some(q) => eval_const_usize(q, "FETCH")?,
                None => 1,
            });
        }
        Ok((limit, offset))
    }

    fn bind_values(&mut self, values: &ast::Values) -> Result<(Plan, Scope), EngineError> {
        if values.rows.is_empty() {
            return Err(EngineError::Plan(
                "VALUES must have at least one row".into(),
            ));
        }
        let width = values.rows[0].len();
        let empty = Scope::default();
        let mut bound_rows: Vec<Vec<BoundExpr>> = Vec::with_capacity(values.rows.len());
        let mut col_types: Vec<DataType> = vec![DataType::Null; width];
        for row in &values.rows {
            if row.len() != width {
                return Err(EngineError::Plan(
                    "VALUES rows must all have the same number of columns".into(),
                ));
            }
            let mut brow = Vec::with_capacity(width);
            for (c, e) in row.iter().enumerate() {
                let be = self.bind_expr(e, &empty)?;
                col_types[c] = coerce_common(&col_types[c], &be.data_type());
                brow.push(be);
            }
            bound_rows.push(brow);
        }
        let mut cols = Vec::with_capacity(width);
        let mut fields = Vec::with_capacity(width);
        for (i, ty) in col_types.into_iter().enumerate() {
            let name = format!("column{}", i + 1);
            fields.push(Field::new(&name, ty.clone(), true));
            cols.push(ColMeta {
                qualifier: None,
                name,
                ty,
            });
        }
        let schema = Arc::new(Schema::new(fields));
        Ok((
            Plan::Values {
                rows: bound_rows,
                schema,
            },
            Scope { cols },
        ))
    }

    fn bind_set_op(
        &mut self,
        op: SetOperator,
        quantifier: SetQuantifier,
        left: &SetExpr,
        right: &SetExpr,
    ) -> Result<(Plan, Scope), EngineError> {
        let is_all = match quantifier {
            SetQuantifier::All => true,
            SetQuantifier::None | SetQuantifier::Distinct => false,
            other => {
                return Err(EngineError::Plan(format!(
                    "set operation modifier '{other}' is not supported"
                )));
            }
        };
        let kind = match (op, is_all) {
            (SetOperator::Union, true) => SetOpKind::UnionAll,
            (SetOperator::Union, false) => SetOpKind::UnionDistinct,
            (SetOperator::Intersect, true) => SetOpKind::IntersectAll,
            (SetOperator::Intersect, false) => SetOpKind::Intersect,
            (SetOperator::Except | SetOperator::Minus, true) => SetOpKind::ExceptAll,
            (SetOperator::Except | SetOperator::Minus, false) => SetOpKind::Except,
        };
        let mut branches = Vec::new();
        self.collect_set_branches(op, is_all, left, &mut branches)?;
        self.collect_set_branches(op, is_all, right, &mut branches)?;

        let first_schema = branches[0].0.schema();
        let width = first_schema.fields().len();
        let mut types: Vec<DataType> = first_schema
            .fields()
            .iter()
            .map(|f| f.data_type().clone())
            .collect();
        for (p, _) in &branches[1..] {
            let s = p.schema();
            if s.fields().len() != width {
                return Err(EngineError::Plan(
                    "queries in a set operation must have the same number of columns".into(),
                ));
            }
            for (i, f) in s.fields().iter().enumerate() {
                types[i] = coerce_common(&types[i], f.data_type());
            }
        }
        let out_fields: Vec<Field> = first_schema
            .fields()
            .iter()
            .zip(&types)
            .map(|(f, t)| Field::new(f.name(), t.clone(), true))
            .collect();
        let out_schema = Arc::new(Schema::new(out_fields));
        let inputs: Vec<Plan> = branches
            .into_iter()
            .map(|(p, _)| align_plan_types(p, &out_schema))
            .collect();
        let out_scope = Scope::from_schema(None, &out_schema);
        Ok((
            Plan::SetOp {
                kind,
                inputs,
                schema: out_schema,
            },
            out_scope,
        ))
    }

    fn collect_set_branches(
        &mut self,
        op: SetOperator,
        is_all: bool,
        expr: &SetExpr,
        out: &mut Vec<(Plan, Scope)>,
    ) -> Result<(), EngineError> {
        if let SetExpr::SetOperation {
            op: inner_op,
            set_quantifier,
            left,
            right,
        } = expr
        {
            let inner_all = match set_quantifier {
                SetQuantifier::All => true,
                SetQuantifier::None | SetQuantifier::Distinct => false,
                other => {
                    return Err(EngineError::Plan(format!(
                        "set operation modifier '{other}' is not supported"
                    )));
                }
            };
            if *inner_op == op && inner_all == is_all && op == SetOperator::Union {
                self.collect_set_branches(op, is_all, left, out)?;
                self.collect_set_branches(op, is_all, right, out)?;
                return Ok(());
            }
        }
        let q = Query {
            with: None,
            body: Box::new(expr.clone()),
            order_by: None,
            limit_clause: None,
            fetch: None,
            locks: Vec::new(),
            for_clause: None,
            settings: None,
            format_clause: None,
            pipe_operators: Vec::new(),
        };
        out.push(self.bind_query_body(&q)?);
        Ok(())
    }

    fn bind_select(
        &mut self,
        sel: &Select,
        order_by: Option<&ast::OrderBy>,
    ) -> Result<(Plan, Scope, bool), EngineError> {
        if sel.into.is_some() {
            return Err(EngineError::Plan("SELECT INTO is not supported".into()));
        }
        if sel.top.is_some() {
            return Err(EngineError::Plan(
                "SELECT TOP is not supported; use LIMIT".into(),
            ));
        }
        if sel.qualify.is_some() {
            return Err(EngineError::Plan(
                "QUALIFY is not supported; filter window results in an outer SELECT".into(),
            ));
        }
        if matches!(sel.distinct, Some(Distinct::On(_))) {
            return Err(EngineError::Plan("DISTINCT ON is not supported".into()));
        }
        if !sel.cluster_by.is_empty()
            || !sel.distribute_by.is_empty()
            || !sel.sort_by.is_empty()
            || !sel.lateral_views.is_empty()
        {
            return Err(EngineError::Plan(
                "CLUSTER BY, DISTRIBUTE BY, SORT BY, and LATERAL VIEW are not supported".into(),
            ));
        }

        // 1. FROM clause
        let (mut plan, scope) = if sel.from.is_empty() {
            let empty_schema = Arc::new(Schema::empty());
            (
                Plan::Empty {
                    rows: 1,
                    schema: empty_schema,
                },
                Scope::default(),
            )
        } else {
            self.bind_from(&sel.from)?
        };

        // 2. WHERE clause
        if let Some(selection) = &sel.selection {
            let pred = self.bind_expr(selection, &scope)?;
            ensure_boolean(&pred, "WHERE")?;
            plan = Plan::Filter {
                input: Box::new(plan),
                predicate: pred,
            };
        }

        // 3. Expand wildcards in SELECT list
        let expanded = expand_select_items(&sel.projection, &scope)?;
        let alias_map: HashMap<String, Expr> = expanded
            .iter()
            .filter_map(|(e, alias)| alias.as_ref().map(|a| (a.clone(), e.clone())))
            .collect();

        // 4. Detect GROUP BY / Aggregates
        let group_exprs = match &sel.group_by {
            GroupByExpr::Expressions(es, mods) => {
                if !mods.is_empty() {
                    return Err(EngineError::Plan(
                        "GROUP BY modifiers (WITH ROLLUP / CUBE / TOTALS) are not supported".into(),
                    ));
                }
                es.clone()
            }
            GroupByExpr::All(mods) => {
                if !mods.is_empty() {
                    return Err(EngineError::Plan(
                        "GROUP BY modifiers are not supported".into(),
                    ));
                }
                // GROUP BY ALL: every non-aggregate select expression
                expanded
                    .iter()
                    .filter(|(e, _)| !expr_has_agg(e))
                    .map(|(e, _)| e.clone())
                    .collect()
            }
        };
        let has_agg = !group_exprs.is_empty()
            || sel.having.is_some()
            || expanded.iter().any(|(e, _)| expr_has_agg(e))
            || order_by.is_some_and(order_by_has_agg);

        if has_agg {
            let mut bound_groups = Vec::with_capacity(group_exprs.len());
            let mut group_ast_exprs = Vec::with_capacity(group_exprs.len());
            let mut agg_scope_cols = Vec::new();
            for ge in &group_exprs {
                let resolved_ast = resolve_group_by_expr(ge, &scope, &expanded, &alias_map)?;
                let be = self.bind_expr(&resolved_ast, &scope)?;
                let name = expr_display_name(&resolved_ast, &scope);
                let qual = expr_qualifier(&resolved_ast, &scope);
                let col_name = expr_col_name(&resolved_ast).unwrap_or(name);
                agg_scope_cols.push(ColMeta {
                    qualifier: qual,
                    name: col_name,
                    ty: be.data_type(),
                });
                group_ast_exprs.push(resolved_ast);
                bound_groups.push(be);
            }

            let mut aggs: Vec<(Expr, AggSpec)> = Vec::new();
            for (e, _) in &expanded {
                self.collect_aggs(e, &scope, &mut aggs)?;
            }
            let resolved_having = sel
                .having
                .as_ref()
                .map(|h| substitute_having_aliases(h, &scope, &alias_map));
            if let Some(ref h) = resolved_having {
                self.collect_aggs(h, &scope, &mut aggs)?;
            }
            if let Some(ob) = order_by
                && let OrderByKind::Expressions(exprs) = &ob.kind
            {
                for o in exprs {
                    self.collect_aggs(&o.expr, &scope, &mut aggs)?;
                }
            }

            let mut agg_fields: Vec<Field> = agg_scope_cols
                .iter()
                .map(|c| Field::new(&c.name, c.ty.clone(), true))
                .collect();
            for (ast_e, spec) in &aggs {
                let name = expr_display_name(ast_e, &scope);
                agg_fields.push(Field::new(&name, spec.return_type.clone(), true));
                agg_scope_cols.push(ColMeta {
                    qualifier: None,
                    name,
                    ty: spec.return_type.clone(),
                });
            }
            let agg_schema = Arc::new(Schema::new(agg_fields));
            let agg_specs: Vec<AggSpec> = aggs.iter().map(|(_, s)| s.clone()).collect();
            let agg_asts: Vec<Expr> = aggs.into_iter().map(|(e, _)| e).collect();
            plan = Plan::Aggregate {
                input: Box::new(plan),
                group_by: bound_groups,
                aggs: agg_specs,
                schema: agg_schema,
            };
            let post_agg_scope = Scope {
                cols: agg_scope_cols,
            };
            let pre_agg_scope = scope;

            if let Some(ref having) = resolved_having {
                let h_expr =
                    self.bind_post_agg_expr(having, &group_ast_exprs, &agg_asts, &post_agg_scope)?;
                ensure_boolean(&h_expr, "HAVING")?;
                plan = Plan::Filter {
                    input: Box::new(plan),
                    predicate: h_expr,
                };
            }

            // Now project & handle windows/order_by/distinct on post-aggregate scope
            return self.finish_select(
                plan,
                &post_agg_scope,
                &pre_agg_scope,
                &expanded,
                Some((&group_ast_exprs, &agg_asts)),
                sel.distinct.as_ref(),
                order_by,
            );
        }

        // Non-aggregate path
        self.finish_select(
            plan,
            &scope,
            &scope,
            &expanded,
            None,
            sel.distinct.as_ref(),
            order_by,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_select(
        &mut self,
        mut plan: Plan,
        active_scope: &Scope,
        name_scope: &Scope,
        expanded: &[(Expr, Option<String>)],
        agg_ctx: Option<(&[Expr], &[Expr])>,
        distinct: Option<&Distinct>,
        order_by: Option<&ast::OrderBy>,
    ) -> Result<(Plan, Scope, bool), EngineError> {
        let mut scope = active_scope.clone();

        // 5. Window functions
        let has_windows = expanded.iter().any(|(e, _)| expr_has_window(e))
            || order_by.is_some_and(order_by_has_window);
        let mut win_asts: Vec<Expr> = Vec::new();
        if has_windows {
            let mut windows: Vec<WindowSpec> = Vec::new();
            for (e, _) in expanded {
                self.collect_windows(e, &scope, agg_ctx, name_scope, &mut win_asts, &mut windows)?;
            }
            if let Some(ob) = order_by
                && let OrderByKind::Expressions(exprs) = &ob.kind
            {
                for o in exprs {
                    self.collect_windows(
                        &o.expr,
                        &scope,
                        agg_ctx,
                        name_scope,
                        &mut win_asts,
                        &mut windows,
                    )?;
                }
            }
            let mut win_fields: Vec<Field> = plan
                .schema()
                .fields()
                .iter()
                .map(|f| f.as_ref().clone())
                .collect();
            for (ast_e, spec) in win_asts.iter().zip(&windows) {
                let wname = expr_display_name(ast_e, name_scope);
                win_fields.push(Field::new(&wname, spec.return_type.clone(), true));
                scope.cols.push(ColMeta {
                    qualifier: None,
                    name: wname,
                    ty: spec.return_type.clone(),
                });
            }
            let win_schema = Arc::new(Schema::new(win_fields));
            plan = Plan::Window {
                input: Box::new(plan),
                windows,
                schema: win_schema,
            };
        }

        let win_base = active_scope.cols.len();

        // 6. Check for UNNEST in SELECT list
        let mut unnest_positions: Vec<usize> = Vec::new();
        let mut proj_exprs: Vec<BoundExpr> = Vec::with_capacity(expanded.len());
        let mut out_cols: Vec<ColMeta> = Vec::with_capacity(expanded.len());
        let mut out_fields: Vec<Field> = Vec::with_capacity(expanded.len());

        for (i, (ast_e, alias)) in expanded.iter().enumerate() {
            let (inner_ast, is_unnest) = unwrap_unnest(ast_e);
            let be = self
                .bind_with_overlays(inner_ast, &scope, name_scope, agg_ctx, &win_asts, win_base)?;
            let col_name = match alias {
                Some(a) => a.clone(),
                None => select_output_name(ast_e, name_scope),
            };
            let ty = be.data_type();
            if is_unnest {
                unnest_positions.push(i);
            }
            proj_exprs.push(be);
            out_fields.push(Field::new(&col_name, ty.clone(), true));
            out_cols.push(ColMeta {
                qualifier: None,
                name: col_name,
                ty,
            });
        }

        // 7. Handle ORDER BY (which may reference output aliases, positions, OR input columns!)
        let is_distinct = matches!(distinct, Some(Distinct::Distinct));
        let mut deferred_order = false;

        if !unnest_positions.is_empty() {
            // Project list columns first, then unnest
            let pre_schema = Arc::new(Schema::new(out_fields.clone()));
            plan = Plan::Project {
                input: Box::new(plan),
                exprs: proj_exprs,
                schema: pre_schema,
            };
            let mut unnested_fields = Vec::with_capacity(out_fields.len());
            for (i, f) in out_fields.into_iter().enumerate() {
                if unnest_positions.contains(&i) {
                    let elem_ty = match f.data_type() {
                        DataType::List(inner)
                        | DataType::LargeList(inner)
                        | DataType::FixedSizeList(inner, _) => inner.data_type().clone(),
                        other => other.clone(),
                    };
                    out_cols[i].ty = elem_ty.clone();
                    unnested_fields.push(Field::new(f.name(), elem_ty, true));
                } else {
                    unnested_fields.push(f);
                }
            }
            let unnest_schema = Arc::new(Schema::new(unnested_fields));
            plan = Plan::Unnest {
                input: Box::new(plan),
                unnest_cols: unnest_positions,
                schema: unnest_schema,
            };
            if is_distinct {
                plan = Plan::Distinct {
                    input: Box::new(plan),
                };
            }
            deferred_order = true;
            return Ok((plan, Scope { cols: out_cols }, deferred_order));
        }

        // Standard projection + optional DISTINCT + ORDER BY
        let out_scope = Scope {
            cols: out_cols.clone(),
        };
        let proj_schema = Arc::new(Schema::new(out_fields.clone()));

        if is_distinct {
            plan = Plan::Project {
                input: Box::new(plan),
                exprs: proj_exprs,
                schema: proj_schema,
            };
            plan = Plan::Distinct {
                input: Box::new(plan),
            };
            if let Some(ob) = order_by {
                let keys = self.bind_order_by_on_output(ob, &out_scope)?;
                if !keys.is_empty() {
                    plan = Plan::Sort {
                        input: Box::new(plan),
                        keys,
                    };
                }
            }
            return Ok((plan, out_scope, false));
        }

        if let Some(ob) = order_by {
            let ob_exprs = match &ob.kind {
                OrderByKind::Expressions(es) => es.clone(),
                OrderByKind::All(_) => out_scope
                    .cols
                    .iter()
                    .enumerate()
                    .map(|(i, _)| OrderByExpr {
                        expr: Expr::Value(Value::Number((i + 1).to_string(), false).into()),
                        options: Default::default(),
                        with_fill: None,
                    })
                    .collect(),
            };
            let mut sort_keys = Vec::with_capacity(ob_exprs.len());
            let mut extra_exprs: Vec<BoundExpr> = Vec::new();
            let mut extra_fields: Vec<Field> = Vec::new();
            let base_len = proj_exprs.len();

            for obe in &ob_exprs {
                let desc = obe.options.asc == Some(false);
                let nulls_first = obe.options.nulls_first.unwrap_or(desc);
                // 1. Positional integer `ORDER BY 1`
                if let Expr::Value(v) = &obe.expr
                    && let Value::Number(s, _) = &v.value
                    && !s.contains(['.', 'e', 'E'])
                {
                    let pos = s.parse::<usize>().ok().filter(|&p| p >= 1 && p <= base_len);
                    let Some(pos) = pos else {
                        return Err(EngineError::Plan(format!(
                            "ORDER BY position {s} is out of range (1..={base_len})"
                        )));
                    };
                    let idx = pos - 1;
                    sort_keys.push(SortKey {
                        expr: BoundExpr::Col(idx, out_cols[idx].ty.clone()),
                        desc,
                        nulls_first,
                    });
                    continue;
                }
                // 2. Output alias match (plain identifier matching an explicit SELECT alias)
                if let Expr::Identifier(id) = &obe.expr
                    && let Some(idx) = expanded
                        .iter()
                        .position(|(_, a)| a.as_deref() == Some(id.value.as_str()))
                {
                    sort_keys.push(SortKey {
                        expr: BoundExpr::Col(idx, out_cols[idx].ty.clone()),
                        desc,
                        nulls_first,
                    });
                    continue;
                }
                // 3. Otherwise bind against input scope (or output scope fallback)
                let bound = match self
                    .bind_with_overlays(&obe.expr, &scope, name_scope, agg_ctx, &win_asts, win_base)
                {
                    Ok(be) => {
                        let extra_idx = base_len + extra_exprs.len();
                        let ty = be.data_type();
                        extra_fields.push(Field::new(
                            format!("__sort_{extra_idx}"),
                            ty.clone(),
                            true,
                        ));
                        extra_exprs.push(be);
                        BoundExpr::Col(extra_idx, ty)
                    }
                    Err(e) => self.bind_expr(&obe.expr, &out_scope).map_err(|_| e)?,
                };
                sort_keys.push(SortKey {
                    expr: bound,
                    desc,
                    nulls_first,
                });
            }

            if extra_exprs.is_empty() {
                plan = Plan::Project {
                    input: Box::new(plan),
                    exprs: proj_exprs,
                    schema: proj_schema,
                };
                if !sort_keys.is_empty() {
                    plan = Plan::Sort {
                        input: Box::new(plan),
                        keys: sort_keys,
                    };
                }
            } else {
                let mut wide_exprs = proj_exprs;
                wide_exprs.extend(extra_exprs);
                let mut wide_fields = out_fields;
                wide_fields.extend(extra_fields);
                let wide_schema = Arc::new(Schema::new(wide_fields));
                plan = Plan::Project {
                    input: Box::new(plan),
                    exprs: wide_exprs,
                    schema: wide_schema,
                };
                plan = Plan::Sort {
                    input: Box::new(plan),
                    keys: sort_keys,
                };
                // Strip the hidden sort columns
                let strip_exprs: Vec<BoundExpr> = out_cols
                    .iter()
                    .enumerate()
                    .map(|(i, c)| BoundExpr::Col(i, c.ty.clone()))
                    .collect();
                plan = Plan::Project {
                    input: Box::new(plan),
                    exprs: strip_exprs,
                    schema: proj_schema,
                };
            }
        } else {
            plan = Plan::Project {
                input: Box::new(plan),
                exprs: proj_exprs,
                schema: proj_schema,
            };
        }

        Ok((plan, out_scope, deferred_order))
    }

    fn bind_order_by_on_output(
        &mut self,
        ob: &ast::OrderBy,
        scope: &Scope,
    ) -> Result<Vec<SortKey>, EngineError> {
        let exprs = match &ob.kind {
            OrderByKind::Expressions(es) => es.clone(),
            OrderByKind::All(_) => scope
                .cols
                .iter()
                .enumerate()
                .map(|(i, _)| OrderByExpr {
                    expr: Expr::Value(Value::Number((i + 1).to_string(), false).into()),
                    options: Default::default(),
                    with_fill: None,
                })
                .collect(),
        };
        let mut keys = Vec::with_capacity(exprs.len());
        for obe in &exprs {
            let desc = obe.options.asc == Some(false);
            let nulls_first = obe.options.nulls_first.unwrap_or(desc);
            if let Expr::Value(v) = &obe.expr
                && let Value::Number(s, _) = &v.value
                && !s.contains(['.', 'e', 'E'])
            {
                let pos = s
                    .parse::<usize>()
                    .ok()
                    .filter(|&p| p >= 1 && p <= scope.cols.len());
                let Some(pos) = pos else {
                    return Err(EngineError::Plan(format!(
                        "ORDER BY position {s} is out of range (1..={})",
                        scope.cols.len()
                    )));
                };
                let idx = pos - 1;
                keys.push(SortKey {
                    expr: BoundExpr::Col(idx, scope.cols[idx].ty.clone()),
                    desc,
                    nulls_first,
                });
                continue;
            }
            let be = self.bind_expr(&obe.expr, scope)?;
            keys.push(SortKey {
                expr: be,
                desc,
                nulls_first,
            });
        }
        Ok(keys)
    }

    fn bind_from(&mut self, from: &[TableWithJoins]) -> Result<(Plan, Scope), EngineError> {
        let mut iter = from.iter();
        let first = iter.next().unwrap();
        let (mut plan, mut scope) = self.bind_table_with_joins(first)?;
        for next in iter {
            let (rp, rs) = self.bind_table_with_joins(next)?;
            (plan, scope) = cross_join(plan, scope, rp, rs);
        }
        Ok((plan, scope))
    }

    fn bind_table_with_joins(
        &mut self,
        twj: &TableWithJoins,
    ) -> Result<(Plan, Scope), EngineError> {
        let (mut plan, mut scope) = self.bind_table_factor(&twj.relation)?;
        for join in &twj.joins {
            let (rp, rs) = self.bind_table_factor(&join.relation)?;
            let (kind, constraint) = match &join.join_operator {
                JoinOperator::Join(c) | JoinOperator::Inner(c) => (JoinKind::Inner, Some(c)),
                JoinOperator::Left(c) | JoinOperator::LeftOuter(c) => (JoinKind::Left, Some(c)),
                JoinOperator::Right(c) | JoinOperator::RightOuter(c) => (JoinKind::Right, Some(c)),
                JoinOperator::FullOuter(c) => (JoinKind::Full, Some(c)),
                JoinOperator::CrossJoin(c) => {
                    if !matches!(c, JoinConstraint::None) {
                        return Err(EngineError::Plan(
                            "CROSS JOIN does not accept ON, USING, or NATURAL".into(),
                        ));
                    }
                    (JoinKind::Cross, None)
                }
                other => {
                    return Err(EngineError::Plan(format!(
                        "unsupported join operator: {other:?}"
                    )));
                }
            };
            let left_len = scope.cols.len();
            let mut combined_cols = scope.cols.clone();
            combined_cols.extend(rs.cols.clone());
            let combined_scope = Scope {
                cols: combined_cols,
            };
            let combined_schema = combined_scope.schema();

            let mut merged_keys: Option<Vec<(String, usize, usize, DataType)>> = None;
            let (on_pairs, filter) = match constraint {
                None | Some(JoinConstraint::None) => (Vec::new(), None),
                Some(JoinConstraint::On(expr)) => {
                    let mut pairs = Vec::new();
                    let mut rem = Vec::new();
                    self.split_join_conjuncts(
                        expr,
                        &scope,
                        &rs,
                        &combined_scope,
                        left_len,
                        &mut pairs,
                        &mut rem,
                    )?;
                    let filter = combine_and(rem);
                    if let Some(ref f) = filter {
                        ensure_boolean(f, "JOIN ON")?;
                    }
                    (pairs, filter)
                }
                Some(JoinConstraint::Using(cols)) => {
                    let mut pairs = Vec::new();
                    let mut merged = Vec::new();
                    for cname in cols {
                        let name = object_name_str(cname);
                        let (li, lc) = scope.resolve_unqualified(&name)?.ok_or_else(|| {
                            EngineError::Plan(format!("column '{name}' not found in left table"))
                        })?;
                        let (ri, rc) = rs.resolve_unqualified(&name)?.ok_or_else(|| {
                            EngineError::Plan(format!("column '{name}' not found in right table"))
                        })?;
                        let common = coerce_comparison(&lc.ty, &rc.ty)?;
                        pairs.push((
                            cast_if_needed(BoundExpr::Col(li, lc.ty.clone()), &common),
                            cast_if_needed(BoundExpr::Col(ri, rc.ty.clone()), &common),
                        ));
                        merged.push((name, li, ri, common));
                    }
                    merged_keys = Some(merged);
                    (pairs, None)
                }
                Some(JoinConstraint::Natural) => {
                    let mut pairs = Vec::new();
                    let mut merged = Vec::new();
                    for (li, lc) in scope.cols.iter().enumerate() {
                        if let Some((ri, rc)) = rs.resolve_unqualified(&lc.name)? {
                            let common = coerce_comparison(&lc.ty, &rc.ty)?;
                            pairs.push((
                                cast_if_needed(BoundExpr::Col(li, lc.ty.clone()), &common),
                                cast_if_needed(BoundExpr::Col(ri, rc.ty.clone()), &common),
                            ));
                            merged.push((lc.name.clone(), li, ri, common));
                        }
                    }
                    merged_keys = Some(merged);
                    (pairs, None)
                }
            };

            plan = Plan::Join {
                left: Box::new(plan),
                right: Box::new(rp),
                kind,
                on: on_pairs,
                filter,
                schema: combined_schema,
            };
            if let Some(merged) = merged_keys {
                // SQL standard: USING / NATURAL merges each shared key column into one column.
                let mut proj_exprs = Vec::new();
                let mut out_cols = Vec::new();
                let mut out_fields = Vec::new();
                let mut left_skip = HashSet::new();
                let mut right_skip = HashSet::new();
                for (name, li, ri, common) in merged {
                    left_skip.insert(li);
                    right_skip.insert(ri);
                    let lc = cast_if_needed(BoundExpr::Col(li, scope.cols[li].ty.clone()), &common);
                    let rc = cast_if_needed(
                        BoundExpr::Col(left_len + ri, rs.cols[ri].ty.clone()),
                        &common,
                    );
                    let expr = match kind {
                        JoinKind::Inner | JoinKind::Left | JoinKind::Cross => lc,
                        JoinKind::Right => rc,
                        JoinKind::Full => BoundExpr::Func {
                            name: "coalesce".into(),
                            args: vec![lc, rc],
                            ty: common.clone(),
                        },
                    };
                    proj_exprs.push(expr);
                    out_fields.push(Field::new(&name, common.clone(), true));
                    out_cols.push(ColMeta {
                        qualifier: None,
                        name,
                        ty: common,
                    });
                }
                for (i, c) in scope.cols.iter().enumerate() {
                    if !left_skip.contains(&i) {
                        proj_exprs.push(BoundExpr::Col(i, c.ty.clone()));
                        out_fields.push(Field::new(&c.name, c.ty.clone(), true));
                        out_cols.push(c.clone());
                    }
                }
                for (i, c) in rs.cols.iter().enumerate() {
                    if !right_skip.contains(&i) {
                        proj_exprs.push(BoundExpr::Col(left_len + i, c.ty.clone()));
                        out_fields.push(Field::new(&c.name, c.ty.clone(), true));
                        out_cols.push(c.clone());
                    }
                }
                let proj_schema = Arc::new(Schema::new(out_fields));
                plan = Plan::Project {
                    input: Box::new(plan),
                    exprs: proj_exprs,
                    schema: proj_schema,
                };
                scope = Scope { cols: out_cols };
            } else {
                scope = combined_scope;
            }
        }
        Ok((plan, scope))
    }

    #[allow(clippy::too_many_arguments)]
    fn split_join_conjuncts(
        &mut self,
        expr: &Expr,
        left_scope: &Scope,
        right_scope: &Scope,
        combined_scope: &Scope,
        left_len: usize,
        pairs: &mut Vec<(BoundExpr, BoundExpr)>,
        rem: &mut Vec<BoundExpr>,
    ) -> Result<(), EngineError> {
        if let Expr::Nested(inner) = expr {
            return self.split_join_conjuncts(
                inner,
                left_scope,
                right_scope,
                combined_scope,
                left_len,
                pairs,
                rem,
            );
        }
        if let Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } = expr
        {
            self.split_join_conjuncts(
                left,
                left_scope,
                right_scope,
                combined_scope,
                left_len,
                pairs,
                rem,
            )?;
            self.split_join_conjuncts(
                right,
                left_scope,
                right_scope,
                combined_scope,
                left_len,
                pairs,
                rem,
            )?;
            return Ok(());
        }
        if let Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } = expr
        {
            let bl = self.bind_expr(left, combined_scope)?;
            let br = self.bind_expr(right, combined_scope)?;
            let l_side = expr_side(&bl, left_len);
            let r_side = expr_side(&br, left_len);
            if l_side == Side::LeftOnly && r_side == Side::RightOnly {
                let common = coerce_comparison(&bl.data_type(), &br.data_type())?;
                let r_shifted = shift_cols(&br, -(left_len as isize));
                pairs.push((
                    cast_if_needed(bl, &common),
                    cast_if_needed(r_shifted, &common),
                ));
                return Ok(());
            }
            if l_side == Side::RightOnly && r_side == Side::LeftOnly {
                let common = coerce_comparison(&bl.data_type(), &br.data_type())?;
                let l_shifted = shift_cols(&bl, -(left_len as isize));
                pairs.push((
                    cast_if_needed(br, &common),
                    cast_if_needed(l_shifted, &common),
                ));
                return Ok(());
            }
        }
        let _ = (left_scope, right_scope);
        rem.push(self.bind_expr(expr, combined_scope)?);
        Ok(())
    }

    fn bind_table_factor(&mut self, tf: &TableFactor) -> Result<(Plan, Scope), EngineError> {
        match tf {
            TableFactor::Table {
                name,
                alias,
                args,
                with_hints,
                version,
                partitions,
                sample,
                ..
            } => {
                if args.is_some() {
                    return Err(EngineError::Plan(format!(
                        "table function '{name}' is not supported"
                    )));
                }
                if !with_hints.is_empty()
                    || version.is_some()
                    || !partitions.is_empty()
                    || sample.is_some()
                {
                    return Err(EngineError::Plan(
                        "table hints, versions, partitions, and SAMPLE clauses are not supported"
                            .into(),
                    ));
                }
                let raw_name = object_name_str(name);
                if let Some((cte_plan, cte_scope)) = self.ctes.get(&raw_name).cloned() {
                    self.charge_plan_nodes(plan_node_count(&cte_plan))?;
                    let mut p = cte_plan;
                    let mut s = cte_scope;
                    let qual = alias
                        .as_ref()
                        .map(|a| a.name.value.clone())
                        .or(Some(raw_name));
                    if let Some(a) = alias
                        && !a.columns.is_empty()
                    {
                        (p, s) = apply_column_aliases(p, s, &a.columns, qual.as_deref())?;
                    } else {
                        for c in &mut s.cols {
                            c.qualifier = qual.clone();
                        }
                    }
                    return Ok((p, s));
                }
                if self.catalog.spec(&raw_name).is_none() {
                    return Err(EngineError::Plan(format!("table '{raw_name}' not found")));
                }
                let source = self
                    .catalog
                    .open(&raw_name)
                    .map_err(|e| EngineError::Scan(crate::table::ScanError::Failed(e)))?;
                let schema = source.schema();
                let qual = alias
                    .as_ref()
                    .map(|a| a.name.value.clone())
                    .unwrap_or_else(|| raw_name.clone());
                let scope = Scope::from_schema(Some(qual.clone()), &schema);
                let plan = Plan::Scan {
                    table: raw_name,
                    source,
                    projection: None,
                    schema,
                };
                if let Some(a) = alias
                    && !a.columns.is_empty()
                {
                    return apply_column_aliases(plan, scope, &a.columns, Some(&qual));
                }
                Ok((plan, scope))
            }
            TableFactor::Derived {
                subquery, alias, ..
            } => {
                let (mut plan, mut scope) = self.bind_query(subquery)?;
                let qual = alias.as_ref().map(|a| a.name.value.clone());
                if let Some(a) = alias
                    && !a.columns.is_empty()
                {
                    (plan, scope) = apply_column_aliases(plan, scope, &a.columns, qual.as_deref())?;
                } else {
                    for c in &mut scope.cols {
                        c.qualifier = qual.clone();
                    }
                }
                Ok((plan, scope))
            }
            TableFactor::NestedJoin {
                table_with_joins,
                alias,
            } => {
                let (plan, mut scope) = self.bind_table_with_joins(table_with_joins)?;
                if let Some(a) = alias {
                    let qual = Some(a.name.value.clone());
                    for c in &mut scope.cols {
                        c.qualifier = qual.clone();
                    }
                }
                Ok((plan, scope))
            }
            TableFactor::UNNEST {
                alias, array_exprs, ..
            } => {
                let empty = Scope::default();
                let mut exprs = Vec::with_capacity(array_exprs.len());
                let mut pre_fields = Vec::new();
                let mut post_fields = Vec::new();
                let mut unnest_cols = Vec::new();
                for (i, ae) in array_exprs.iter().enumerate() {
                    let be = self.bind_expr(ae, &empty)?;
                    let ty = be.data_type();
                    let elem_ty = match &ty {
                        DataType::List(f) | DataType::LargeList(f) => f.data_type().clone(),
                        other => other.clone(),
                    };
                    let cname = format!("unnest_{i}");
                    pre_fields.push(Field::new(&cname, ty, true));
                    post_fields.push(Field::new(&cname, elem_ty, true));
                    exprs.push(be);
                    unnest_cols.push(i);
                }
                let empty_plan = Plan::Empty {
                    rows: 1,
                    schema: Arc::new(Schema::empty()),
                };
                let proj = Plan::Project {
                    input: Box::new(empty_plan),
                    exprs,
                    schema: Arc::new(Schema::new(pre_fields)),
                };
                let unnest_schema = Arc::new(Schema::new(post_fields));
                let plan = Plan::Unnest {
                    input: Box::new(proj),
                    unnest_cols,
                    schema: Arc::clone(&unnest_schema),
                };
                let qual = alias.as_ref().map(|a| a.name.value.clone());
                let scope = Scope::from_schema(qual.clone(), &unnest_schema);
                if let Some(a) = alias
                    && !a.columns.is_empty()
                {
                    return apply_column_aliases(plan, scope, &a.columns, qual.as_deref());
                }
                Ok((plan, scope))
            }
            other => Err(EngineError::Plan(format!("unsupported FROM item: {other}"))),
        }
    }

    fn collect_aggs(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        out: &mut Vec<(Expr, AggSpec)>,
    ) -> Result<(), EngineError> {
        match expr {
            Expr::Function(f) => {
                if f.over.is_some() {
                    // Window function: its arguments may contain aggregates? Usually not, skip its own call
                    return Ok(());
                }
                let fname = f.name.to_string().to_ascii_lowercase();
                if is_agg_name(&fname) {
                    if !out.iter().any(|(e, _)| e == expr) {
                        let spec = self.bind_agg_spec(f, &fname, scope)?;
                        out.push((expr.clone(), spec));
                    }
                    return Ok(());
                }
                for a in func_arg_exprs(&f.args) {
                    self.collect_aggs(a, scope, out)?;
                }
                Ok(())
            }
            Expr::BinaryOp { left, right, .. }
            | Expr::IsDistinctFrom(left, right)
            | Expr::IsNotDistinctFrom(left, right) => {
                self.collect_aggs(left, scope, out)?;
                self.collect_aggs(right, scope, out)
            }
            Expr::UnaryOp { expr: e, .. }
            | Expr::Nested(e)
            | Expr::Cast { expr: e, .. }
            | Expr::IsNull(e)
            | Expr::IsNotNull(e)
            | Expr::IsTrue(e)
            | Expr::IsFalse(e)
            | Expr::IsNotTrue(e)
            | Expr::IsNotFalse(e) => self.collect_aggs(e, scope, out),
            Expr::Between {
                expr: e, low, high, ..
            } => {
                self.collect_aggs(e, scope, out)?;
                self.collect_aggs(low, scope, out)?;
                self.collect_aggs(high, scope, out)
            }
            Expr::InList { expr: e, list, .. } => {
                self.collect_aggs(e, scope, out)?;
                for item in list {
                    self.collect_aggs(item, scope, out)?;
                }
                Ok(())
            }
            Expr::Like {
                expr: e, pattern, ..
            }
            | Expr::ILike {
                expr: e, pattern, ..
            } => {
                self.collect_aggs(e, scope, out)?;
                self.collect_aggs(pattern, scope, out)
            }
            Expr::Case {
                operand,
                conditions,
                else_result,
                ..
            } => {
                if let Some(op) = operand {
                    self.collect_aggs(op, scope, out)?;
                }
                for cw in conditions {
                    self.collect_aggs(&cw.condition, scope, out)?;
                    self.collect_aggs(&cw.result, scope, out)?;
                }
                if let Some(el) = else_result {
                    self.collect_aggs(el, scope, out)?;
                }
                Ok(())
            }
            Expr::CompoundFieldAccess { root, .. } => self.collect_aggs(root, scope, out),
            Expr::Extract { expr: e, .. } => self.collect_aggs(e, scope, out),
            Expr::Substring {
                expr: e,
                substring_from,
                substring_for,
                ..
            } => {
                self.collect_aggs(e, scope, out)?;
                if let Some(f) = substring_from {
                    self.collect_aggs(f, scope, out)?;
                }
                if let Some(l) = substring_for {
                    self.collect_aggs(l, scope, out)?;
                }
                Ok(())
            }
            Expr::Trim {
                expr: e, trim_what, ..
            } => {
                self.collect_aggs(e, scope, out)?;
                if let Some(w) = trim_what {
                    self.collect_aggs(w, scope, out)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn bind_agg_spec(
        &mut self,
        f: &Function,
        fname: &str,
        scope: &Scope,
    ) -> Result<AggSpec, EngineError> {
        let mut distinct = false;
        let mut bound_args = Vec::new();
        let mut order_by = Vec::new();
        if let FunctionArguments::List(list) = &f.args {
            distinct = matches!(
                list.duplicate_treatment,
                Some(ast::DuplicateTreatment::Distinct)
            );
            for arg in &list.args {
                match arg {
                    FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => {
                        // count(*) has empty args
                    }
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e))
                    | FunctionArg::Named {
                        arg: FunctionArgExpr::Expr(e),
                        ..
                    } => {
                        bound_args.push(self.bind_expr(e, scope)?);
                    }
                    _ => {}
                }
            }
            for clause in &list.clauses {
                if let ast::FunctionArgumentClause::OrderBy(obs) = clause {
                    for obe in obs {
                        let desc = obe.options.asc == Some(false);
                        let nulls_first = obe.options.nulls_first.unwrap_or(desc);
                        order_by.push(SortKey {
                            expr: self.bind_expr(&obe.expr, scope)?,
                            desc,
                            nulls_first,
                        });
                    }
                }
            }
        }
        let filter = f
            .filter
            .as_deref()
            .map(|e| -> Result<BoundExpr, EngineError> {
                let be = self.bind_expr(e, scope)?;
                ensure_boolean(&be, "FILTER")?;
                Ok(be)
            })
            .transpose()?;
        let arg_types: Vec<DataType> = bound_args.iter().map(BoundExpr::data_type).collect();
        let return_type = infer_agg_type(fname, &arg_types)?;
        Ok(AggSpec {
            name: fname.to_string(),
            args: bound_args,
            distinct,
            filter,
            order_by,
            return_type,
        })
    }

    fn collect_windows(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        agg_ctx: Option<(&[Expr], &[Expr])>,
        name_scope: &Scope,
        win_asts: &mut Vec<Expr>,
        windows: &mut Vec<WindowSpec>,
    ) -> Result<(), EngineError> {
        match expr {
            Expr::Function(f) if f.over.is_some() => {
                if !win_asts.iter().any(|e| e == expr) {
                    let spec = self.bind_window_spec(f, scope, agg_ctx, name_scope)?;
                    win_asts.push(expr.clone());
                    windows.push(spec);
                }
                Ok(())
            }
            Expr::Function(f) => {
                for a in func_arg_exprs(&f.args) {
                    self.collect_windows(a, scope, agg_ctx, name_scope, win_asts, windows)?;
                }
                Ok(())
            }
            Expr::BinaryOp { left, right, .. } => {
                self.collect_windows(left, scope, agg_ctx, name_scope, win_asts, windows)?;
                self.collect_windows(right, scope, agg_ctx, name_scope, win_asts, windows)
            }
            Expr::UnaryOp { expr: e, .. }
            | Expr::Nested(e)
            | Expr::Cast { expr: e, .. }
            | Expr::IsNull(e)
            | Expr::IsNotNull(e) => {
                self.collect_windows(e, scope, agg_ctx, name_scope, win_asts, windows)
            }
            Expr::Case {
                operand,
                conditions,
                else_result,
                ..
            } => {
                if let Some(op) = operand {
                    self.collect_windows(op, scope, agg_ctx, name_scope, win_asts, windows)?;
                }
                for cw in conditions {
                    self.collect_windows(
                        &cw.condition,
                        scope,
                        agg_ctx,
                        name_scope,
                        win_asts,
                        windows,
                    )?;
                    self.collect_windows(
                        &cw.result, scope, agg_ctx, name_scope, win_asts, windows,
                    )?;
                }
                if let Some(el) = else_result {
                    self.collect_windows(el, scope, agg_ctx, name_scope, win_asts, windows)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn bind_window_spec(
        &mut self,
        f: &Function,
        scope: &Scope,
        agg_ctx: Option<(&[Expr], &[Expr])>,
        name_scope: &Scope,
    ) -> Result<WindowSpec, EngineError> {
        let fname = f.name.to_string().to_ascii_lowercase();
        let bind_sub = |b: &mut Self, e: &Expr| -> Result<BoundExpr, EngineError> {
            let _ = name_scope;
            match agg_ctx {
                Some((gs, ags)) => b.bind_post_agg_expr(e, gs, ags, scope),
                None => b.bind_expr(e, scope),
            }
        };
        let mut bound_args = Vec::new();
        if let FunctionArguments::List(list) = &f.args {
            if matches!(
                list.duplicate_treatment,
                Some(ast::DuplicateTreatment::Distinct)
            ) {
                return Err(EngineError::Plan(
                    "DISTINCT inside window function calls is not supported".into(),
                ));
            }
            if !list.clauses.is_empty() {
                return Err(EngineError::Plan(
                    "ORDER BY inside window function arguments is not supported; use OVER (ORDER BY ...)".into(),
                ));
            }
            for arg in &list.args {
                match arg {
                    FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => {}
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e))
                    | FunctionArg::Named {
                        arg: FunctionArgExpr::Expr(e),
                        ..
                    } => {
                        bound_args.push(bind_sub(self, e)?);
                    }
                    _ => {}
                }
            }
        }
        let Some(WindowType::WindowSpec(ws)) = &f.over else {
            return Err(EngineError::Plan(
                "named WINDOW references are not supported; write OVER (...) inline".into(),
            ));
        };
        let partition_by: Vec<BoundExpr> = ws
            .partition_by
            .iter()
            .map(|e| bind_sub(self, e))
            .collect::<Result<_, _>>()?;
        let order_by: Vec<SortKey> = ws
            .order_by
            .iter()
            .map(|obe| {
                let desc = obe.options.asc == Some(false);
                let nulls_first = obe.options.nulls_first.unwrap_or(desc);
                Ok(SortKey {
                    expr: bind_sub(self, &obe.expr)?,
                    desc,
                    nulls_first,
                })
            })
            .collect::<Result<_, EngineError>>()?;
        let frame = match &ws.window_frame {
            Some(wf) => {
                let units = match wf.units {
                    AstFrameUnits::Rows => FrameUnits::Rows,
                    AstFrameUnits::Range => FrameUnits::Range,
                    AstFrameUnits::Groups => {
                        return Err(EngineError::Plan(
                            "GROUPS window frames are not supported; use ROWS or RANGE".into(),
                        ));
                    }
                };
                let start = convert_frame_bound(&wf.start_bound)?;
                let end = match &wf.end_bound {
                    Some(b) => convert_frame_bound(b)?,
                    None => FrameBound::CurrentRow,
                };
                if units == FrameUnits::Range
                    && (matches!(start, FrameBound::Preceding(_) | FrameBound::Following(_))
                        || matches!(end, FrameBound::Preceding(_) | FrameBound::Following(_)))
                {
                    return Err(EngineError::Plan(
                        "RANGE window frames with numeric offsets are not supported; use ROWS or UNBOUNDED / CURRENT ROW".into(),
                    ));
                }
                let frame = WindowFrame { units, start, end };
                validate_frame(frame)?;
                frame
            }
            None => {
                if order_by.is_empty() {
                    WindowFrame {
                        units: FrameUnits::Rows,
                        start: FrameBound::UnboundedPreceding,
                        end: FrameBound::UnboundedFollowing,
                    }
                } else {
                    WindowFrame {
                        units: FrameUnits::Range,
                        start: FrameBound::UnboundedPreceding,
                        end: FrameBound::CurrentRow,
                    }
                }
            }
        };
        let filter = f
            .filter
            .as_deref()
            .map(|e| -> Result<BoundExpr, EngineError> {
                let be = bind_sub(self, e)?;
                ensure_boolean(&be, "FILTER")?;
                Ok(be)
            })
            .transpose()?;
        let arg_types: Vec<DataType> = bound_args.iter().map(BoundExpr::data_type).collect();
        let return_type = infer_window_type(&fname, &arg_types)?;
        Ok(WindowSpec {
            func_name: fname,
            args: bound_args,
            partition_by,
            order_by,
            frame,
            filter,
            return_type,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_with_overlays(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        name_scope: &Scope,
        agg_ctx: Option<(&[Expr], &[Expr])>,
        win_asts: &[Expr],
        win_base: usize,
    ) -> Result<BoundExpr, EngineError> {
        if let Some(idx) = win_asts.iter().position(|w| w == expr) {
            let col = win_base + idx;
            return Ok(BoundExpr::Col(col, scope.cols[col].ty.clone()));
        }
        if !win_asts.is_empty() && expr_has_window(expr) {
            return self
                .bind_compound_with_overlays(expr, scope, name_scope, agg_ctx, win_asts, win_base);
        }
        match agg_ctx {
            Some((gs, ags)) => self.bind_post_agg_expr(expr, gs, ags, scope),
            None => self.bind_expr(expr, scope),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_compound_with_overlays(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        name_scope: &Scope,
        agg_ctx: Option<(&[Expr], &[Expr])>,
        win_asts: &[Expr],
        win_base: usize,
    ) -> Result<BoundExpr, EngineError> {
        match expr {
            Expr::Nested(inner) => {
                self.bind_with_overlays(inner, scope, name_scope, agg_ctx, win_asts, win_base)
            }
            Expr::BinaryOp { left, op, right } => {
                let l =
                    self.bind_with_overlays(left, scope, name_scope, agg_ctx, win_asts, win_base)?;
                let r =
                    self.bind_with_overlays(right, scope, name_scope, agg_ctx, win_asts, win_base)?;
                build_binary(l, op, r)
            }
            Expr::UnaryOp { op, expr: inner } => {
                let e =
                    self.bind_with_overlays(inner, scope, name_scope, agg_ctx, win_asts, win_base)?;
                build_unary(op, e)
            }
            Expr::Cast {
                kind,
                expr: inner,
                data_type,
                ..
            } => {
                let e =
                    self.bind_with_overlays(inner, scope, name_scope, agg_ctx, win_asts, win_base)?;
                let ty = parse_sql_type(data_type)?;
                Ok(BoundExpr::Cast {
                    expr: Box::new(e),
                    ty,
                    try_cast: matches!(kind, ast::CastKind::TryCast | ast::CastKind::SafeCast),
                })
            }
            Expr::Function(f) => {
                let fname = f.name.to_string().to_ascii_lowercase();
                let args: Vec<BoundExpr> = func_arg_exprs(&f.args)
                    .into_iter()
                    .map(|a| {
                        self.bind_with_overlays(a, scope, name_scope, agg_ctx, win_asts, win_base)
                    })
                    .collect::<Result<_, _>>()?;
                let ty = infer_func_type(&fname, &args)?;
                Ok(BoundExpr::Func {
                    name: fname,
                    args,
                    ty,
                })
            }
            _ => match agg_ctx {
                Some((gs, ags)) => self.bind_post_agg_expr(expr, gs, ags, scope),
                None => self.bind_expr(expr, scope),
            },
        }
    }

    fn bind_post_agg_expr(
        &mut self,
        expr: &Expr,
        group_asts: &[Expr],
        agg_asts: &[Expr],
        post_scope: &Scope,
    ) -> Result<BoundExpr, EngineError> {
        if let Some(i) = group_asts.iter().position(|g| g == expr) {
            return Ok(BoundExpr::Col(i, post_scope.cols[i].ty.clone()));
        }
        if let Some(j) = agg_asts.iter().position(|a| a == expr) {
            let idx = group_asts.len() + j;
            return Ok(BoundExpr::Col(idx, post_scope.cols[idx].ty.clone()));
        }
        match expr {
            Expr::Nested(inner) => self.bind_post_agg_expr(inner, group_asts, agg_asts, post_scope),
            Expr::BinaryOp { left, op, right } => {
                let l = self.bind_post_agg_expr(left, group_asts, agg_asts, post_scope)?;
                let r = self.bind_post_agg_expr(right, group_asts, agg_asts, post_scope)?;
                build_binary(l, op, r)
            }
            Expr::UnaryOp { op, expr: inner } => {
                let e = self.bind_post_agg_expr(inner, group_asts, agg_asts, post_scope)?;
                build_unary(op, e)
            }
            Expr::Cast {
                kind,
                expr: inner,
                data_type,
                ..
            } => {
                let e = self.bind_post_agg_expr(inner, group_asts, agg_asts, post_scope)?;
                let ty = parse_sql_type(data_type)?;
                Ok(BoundExpr::Cast {
                    expr: Box::new(e),
                    ty,
                    try_cast: matches!(kind, ast::CastKind::TryCast | ast::CastKind::SafeCast),
                })
            }
            Expr::IsNull(e) => Ok(BoundExpr::IsNull {
                expr: Box::new(self.bind_post_agg_expr(e, group_asts, agg_asts, post_scope)?),
                negated: false,
            }),
            Expr::IsNotNull(e) => Ok(BoundExpr::IsNull {
                expr: Box::new(self.bind_post_agg_expr(e, group_asts, agg_asts, post_scope)?),
                negated: true,
            }),
            Expr::Case {
                operand,
                conditions,
                else_result,
                ..
            } => {
                let op = operand
                    .as_deref()
                    .map(|e| self.bind_post_agg_expr(e, group_asts, agg_asts, post_scope))
                    .transpose()?;
                let mut wt = Vec::with_capacity(conditions.len());
                for cw in conditions {
                    let w =
                        self.bind_post_agg_expr(&cw.condition, group_asts, agg_asts, post_scope)?;
                    let t =
                        self.bind_post_agg_expr(&cw.result, group_asts, agg_asts, post_scope)?;
                    wt.push((w, t));
                }
                let el = else_result
                    .as_deref()
                    .map(|e| self.bind_post_agg_expr(e, group_asts, agg_asts, post_scope))
                    .transpose()?;
                build_case(op, wt, el)
            }
            Expr::Function(f) => {
                let fname = f.name.to_string().to_ascii_lowercase();
                let args: Vec<BoundExpr> = func_arg_exprs(&f.args)
                    .into_iter()
                    .map(|a| self.bind_post_agg_expr(a, group_asts, agg_asts, post_scope))
                    .collect::<Result<_, _>>()?;
                let ty = infer_func_type(&fname, &args)?;
                Ok(BoundExpr::Func {
                    name: fname,
                    args,
                    ty,
                })
            }
            Expr::Between {
                expr: e,
                negated,
                low,
                high,
            } => {
                let be = self.bind_post_agg_expr(e, group_asts, agg_asts, post_scope)?;
                let blo = self.bind_post_agg_expr(low, group_asts, agg_asts, post_scope)?;
                let bhi = self.bind_post_agg_expr(high, group_asts, agg_asts, post_scope)?;
                build_between(be, blo, bhi, *negated)
            }
            Expr::InList {
                expr: e,
                list,
                negated,
            } => {
                let be = self.bind_post_agg_expr(e, group_asts, agg_asts, post_scope)?;
                let items: Vec<BoundExpr> = list
                    .iter()
                    .map(|x| self.bind_post_agg_expr(x, group_asts, agg_asts, post_scope))
                    .collect::<Result<_, _>>()?;
                build_in_list(be, items, *negated)
            }
            Expr::Like {
                negated,
                expr: e,
                pattern,
                escape_char,
                ..
            } => Ok(BoundExpr::Like {
                expr: Box::new(self.bind_post_agg_expr(e, group_asts, agg_asts, post_scope)?),
                pattern: Box::new(
                    self.bind_post_agg_expr(pattern, group_asts, agg_asts, post_scope)?,
                ),
                escape: extract_escape_char(escape_char)?,
                case_insensitive: false,
                negated: *negated,
            }),
            Expr::ILike {
                negated,
                expr: e,
                pattern,
                escape_char,
                ..
            } => Ok(BoundExpr::Like {
                expr: Box::new(self.bind_post_agg_expr(e, group_asts, agg_asts, post_scope)?),
                pattern: Box::new(
                    self.bind_post_agg_expr(pattern, group_asts, agg_asts, post_scope)?,
                ),
                escape: extract_escape_char(escape_char)?,
                case_insensitive: true,
                negated: *negated,
            }),
            _ => self.bind_expr(expr, post_scope),
        }
    }

    fn bind_expr(&mut self, expr: &Expr, scope: &Scope) -> Result<BoundExpr, EngineError> {
        match expr {
            Expr::Nested(inner) => self.bind_expr(inner, scope),
            Expr::Identifier(id) => {
                let (idx, col) = scope
                    .resolve_unqualified(&id.value)?
                    .ok_or_else(|| EngineError::Plan(format!("column '{}' not found", id.value)))?;
                Ok(BoundExpr::Col(idx, col.ty.clone()))
            }
            Expr::CompoundIdentifier(parts) => self.bind_compound_ident(parts, scope),
            Expr::Value(v) => bind_value(&v.value),
            Expr::TypedString(ts) => bind_typed_string(&ts.data_type, &ts.value.to_string()),
            Expr::Interval(iv) => bind_interval(iv),
            Expr::UnaryOp {
                op: UnaryOperator::Minus,
                expr: inner,
            } => {
                // Fold negative integer literal directly so `-9223372036854775808` is `i64::MIN`
                if let Expr::Value(v) = inner.as_ref()
                    && let Value::Number(s, _) = &v.value
                    && let Ok(n) = format!("-{s}").parse::<i64>()
                {
                    return Ok(BoundExpr::Lit(Val::I64(n), DataType::Int64));
                }
                let e = self.bind_expr(inner, scope)?;
                build_unary(&UnaryOperator::Minus, e)
            }
            Expr::UnaryOp { op, expr: inner } => {
                let e = self.bind_expr(inner, scope)?;
                build_unary(op, e)
            }
            Expr::BinaryOp { left, op, right } => {
                let l = self.bind_expr(left, scope)?;
                let r = self.bind_expr(right, scope)?;
                build_binary(l, op, r)
            }
            Expr::Cast {
                kind,
                expr: inner,
                data_type,
                ..
            } => {
                let e = self.bind_expr(inner, scope)?;
                let ty = parse_sql_type(data_type)?;
                Ok(BoundExpr::Cast {
                    expr: Box::new(e),
                    ty,
                    try_cast: matches!(kind, ast::CastKind::TryCast | ast::CastKind::SafeCast),
                })
            }
            Expr::IsNull(e) => Ok(BoundExpr::IsNull {
                expr: Box::new(self.bind_expr(e, scope)?),
                negated: false,
            }),
            Expr::IsNotNull(e) => Ok(BoundExpr::IsNull {
                expr: Box::new(self.bind_expr(e, scope)?),
                negated: true,
            }),
            Expr::IsTrue(e) => {
                let be = self.bind_expr(e, scope)?;
                ensure_boolean(&be, "IS TRUE")?;
                Ok(BoundExpr::IsBool {
                    expr: Box::new(be),
                    target: true,
                    negated: false,
                })
            }
            Expr::IsNotTrue(e) => {
                let be = self.bind_expr(e, scope)?;
                ensure_boolean(&be, "IS NOT TRUE")?;
                Ok(BoundExpr::IsBool {
                    expr: Box::new(be),
                    target: true,
                    negated: true,
                })
            }
            Expr::IsFalse(e) => {
                let be = self.bind_expr(e, scope)?;
                ensure_boolean(&be, "IS FALSE")?;
                Ok(BoundExpr::IsBool {
                    expr: Box::new(be),
                    target: false,
                    negated: false,
                })
            }
            Expr::IsNotFalse(e) => {
                let be = self.bind_expr(e, scope)?;
                ensure_boolean(&be, "IS NOT FALSE")?;
                Ok(BoundExpr::IsBool {
                    expr: Box::new(be),
                    target: false,
                    negated: true,
                })
            }
            Expr::IsDistinctFrom(l, r) => {
                let bl = self.bind_expr(l, scope)?;
                let br = self.bind_expr(r, scope)?;
                let common = coerce_comparison(&bl.data_type(), &br.data_type())?;
                Ok(BoundExpr::IsDistinct {
                    left: Box::new(cast_if_needed(bl, &common)),
                    right: Box::new(cast_if_needed(br, &common)),
                    negated: false,
                })
            }
            Expr::IsNotDistinctFrom(l, r) => {
                let bl = self.bind_expr(l, scope)?;
                let br = self.bind_expr(r, scope)?;
                let common = coerce_comparison(&bl.data_type(), &br.data_type())?;
                Ok(BoundExpr::IsDistinct {
                    left: Box::new(cast_if_needed(bl, &common)),
                    right: Box::new(cast_if_needed(br, &common)),
                    negated: true,
                })
            }
            Expr::Between {
                expr: e,
                negated,
                low,
                high,
            } => {
                let be = self.bind_expr(e, scope)?;
                let blo = self.bind_expr(low, scope)?;
                let bhi = self.bind_expr(high, scope)?;
                build_between(be, blo, bhi, *negated)
            }
            Expr::InList {
                expr: e,
                list,
                negated,
            } => {
                let be = self.bind_expr(e, scope)?;
                let items: Vec<BoundExpr> = list
                    .iter()
                    .map(|x| self.bind_expr(x, scope))
                    .collect::<Result<_, _>>()?;
                build_in_list(be, items, *negated)
            }
            Expr::Like {
                negated,
                expr: e,
                pattern,
                escape_char,
                ..
            } => Ok(BoundExpr::Like {
                expr: Box::new(self.bind_expr(e, scope)?),
                pattern: Box::new(self.bind_expr(pattern, scope)?),
                escape: extract_escape_char(escape_char)?,
                case_insensitive: false,
                negated: *negated,
            }),
            Expr::ILike {
                negated,
                expr: e,
                pattern,
                escape_char,
                ..
            } => Ok(BoundExpr::Like {
                expr: Box::new(self.bind_expr(e, scope)?),
                pattern: Box::new(self.bind_expr(pattern, scope)?),
                escape: extract_escape_char(escape_char)?,
                case_insensitive: true,
                negated: *negated,
            }),
            Expr::Case {
                operand,
                conditions,
                else_result,
                ..
            } => {
                let op = operand
                    .as_deref()
                    .map(|e| self.bind_expr(e, scope))
                    .transpose()?;
                let mut wt = Vec::with_capacity(conditions.len());
                for cw in conditions {
                    let w = self.bind_expr(&cw.condition, scope)?;
                    let t = self.bind_expr(&cw.result, scope)?;
                    wt.push((w, t));
                }
                let el = else_result
                    .as_deref()
                    .map(|e| self.bind_expr(e, scope))
                    .transpose()?;
                build_case(op, wt, el)
            }
            Expr::Extract { field, expr: e, .. } => {
                let part = BoundExpr::Lit(Val::Str(field.to_string()), DataType::Utf8);
                let arg = self.bind_expr(e, scope)?;
                let args = vec![part, arg];
                let ty = infer_func_type("extract", &args)?;
                Ok(BoundExpr::Func {
                    name: "extract".into(),
                    args,
                    ty,
                })
            }
            Expr::Substring {
                expr: e,
                substring_from,
                substring_for,
                ..
            } => {
                if substring_from.is_none() && substring_for.is_none() {
                    return Err(EngineError::Plan(
                        "function 'substr' expects 2..=3 argument(s), got 1".into(),
                    ));
                }
                let mut args = vec![self.bind_expr(e, scope)?];
                if let Some(f) = substring_from {
                    args.push(self.bind_expr(f, scope)?);
                } else {
                    args.push(BoundExpr::Lit(Val::I64(1), DataType::Int64));
                }
                if let Some(l) = substring_for {
                    args.push(self.bind_expr(l, scope)?);
                }
                Ok(BoundExpr::Func {
                    name: "substr".into(),
                    args,
                    ty: DataType::Utf8,
                })
            }
            Expr::Trim {
                expr: e,
                trim_where,
                trim_what,
                ..
            } => {
                let fname = match trim_where {
                    Some(ast::TrimWhereField::Leading) => "ltrim",
                    Some(ast::TrimWhereField::Trailing) => "rtrim",
                    _ => "trim",
                };
                let mut args = vec![self.bind_expr(e, scope)?];
                if let Some(w) = trim_what {
                    args.push(self.bind_expr(w, scope)?);
                }
                Ok(BoundExpr::Func {
                    name: fname.into(),
                    args,
                    ty: DataType::Utf8,
                })
            }
            Expr::Position { expr: sub, r#in } => {
                let needle = self.bind_expr(sub, scope)?;
                let hay = self.bind_expr(r#in, scope)?;
                Ok(BoundExpr::Func {
                    name: "strpos".into(),
                    args: vec![hay, needle],
                    ty: DataType::Int64,
                })
            }
            Expr::Array(arr) => {
                let args: Vec<BoundExpr> = arr
                    .elem
                    .iter()
                    .map(|e| self.bind_expr(e, scope))
                    .collect::<Result<_, _>>()?;
                let ty = infer_func_type("make_array", &args)?;
                Ok(BoundExpr::Func {
                    name: "make_array".into(),
                    args,
                    ty,
                })
            }
            Expr::Function(f) => {
                let fname = f.name.to_string().to_ascii_lowercase();
                let args: Vec<BoundExpr> = func_arg_exprs(&f.args)
                    .into_iter()
                    .map(|a| self.bind_expr(a, scope))
                    .collect::<Result<_, _>>()?;
                let ty = infer_func_type(&fname, &args)?;
                Ok(BoundExpr::Func {
                    name: fname,
                    args,
                    ty,
                })
            }
            Expr::CompoundFieldAccess { root, access_chain } => {
                let mut cur = self.bind_expr(root, scope)?;
                for step in access_chain {
                    cur = self.bind_access_step(cur, step, scope)?;
                }
                Ok(cur)
            }
            Expr::Subquery(q) => {
                let (plan, _) = self.bind_query(q)?;
                let schema = plan.schema();
                if schema.fields().len() != 1 {
                    return Err(EngineError::Plan(
                        "scalar subquery must return exactly one column".into(),
                    ));
                }
                let ty = schema.field(0).data_type().clone();
                let id = self.alloc_subquery_id();
                Ok(BoundExpr::ScalarSubquery {
                    id,
                    plan: Box::new(plan),
                    ty,
                })
            }
            Expr::InSubquery {
                expr: e,
                subquery,
                negated,
            } => {
                let inner = self.bind_expr(e, scope)?;
                let (mut plan, _) = self.bind_query(subquery)?;
                let sub_schema = plan.schema();
                if sub_schema.fields().len() != 1 {
                    return Err(EngineError::Plan(
                        "IN subquery must return exactly one column".into(),
                    ));
                }
                let sub_ty = sub_schema.field(0).data_type();
                let common = coerce_comparison(&inner.data_type(), sub_ty)?;
                let inner = cast_if_needed(inner, &common);
                if sub_ty != &common {
                    let target_schema = Arc::new(Schema::new(vec![Field::new(
                        sub_schema.field(0).name(),
                        common,
                        true,
                    )]));
                    plan = align_plan_types(plan, &target_schema);
                }
                let id = self.alloc_subquery_id();
                Ok(BoundExpr::InSubquery {
                    id,
                    expr: Box::new(inner),
                    plan: Box::new(plan),
                    negated: *negated,
                })
            }
            Expr::Exists { subquery, negated } => {
                let (plan, _) = self.bind_query(subquery)?;
                let id = self.alloc_subquery_id();
                Ok(BoundExpr::Exists {
                    id,
                    plan: Box::new(plan),
                    negated: *negated,
                })
            }
            other => Err(EngineError::Plan(format!(
                "unsupported SQL expression: {other}"
            ))),
        }
    }

    fn bind_compound_ident(
        &self,
        parts: &[Ident],
        scope: &Scope,
    ) -> Result<BoundExpr, EngineError> {
        if parts.len() == 2 {
            let (q, c) = (&parts[0].value, &parts[1].value);
            if let Some((idx, col)) = scope.resolve_qualified(q, c)? {
                return Ok(BoundExpr::Col(idx, col.ty.clone()));
            }
            // Fallback: struct field access `col.field`
            if let Some((idx, col)) = scope.resolve_unqualified(q)? {
                return struct_field_expr(BoundExpr::Col(idx, col.ty.clone()), c);
            }
            return Err(EngineError::Plan(format!("column '{q}.{c}' not found")));
        }
        if parts.len() >= 3 {
            let (q, c) = (&parts[0].value, &parts[1].value);
            let mut cur = if let Some((idx, col)) = scope.resolve_qualified(q, c)? {
                BoundExpr::Col(idx, col.ty.clone())
            } else {
                return Err(EngineError::Plan(format!("column '{q}.{c}' not found")));
            };
            for field in &parts[2..] {
                cur = struct_field_expr(cur, &field.value)?;
            }
            return Ok(cur);
        }
        Err(EngineError::Plan("empty identifier".into()))
    }

    fn bind_access_step(
        &mut self,
        base: BoundExpr,
        step: &AccessExpr,
        scope: &Scope,
    ) -> Result<BoundExpr, EngineError> {
        match step {
            AccessExpr::Dot(Expr::Identifier(id)) => struct_field_expr(base, &id.value),
            AccessExpr::Subscript(Subscript::Index { index }) => {
                if let Expr::Value(v) = index
                    && let Value::SingleQuotedString(fname) = &v.value
                {
                    return struct_field_expr(base, fname);
                }
                let idx_expr = self.bind_expr(index, scope)?;
                let ty = match base.data_type() {
                    DataType::List(f) | DataType::LargeList(f) | DataType::FixedSizeList(f, _) => {
                        f.data_type().clone()
                    }
                    DataType::Map(f, _) => match f.data_type() {
                        DataType::Struct(fs) if fs.len() >= 2 => fs[1].data_type().clone(),
                        _ => DataType::Null,
                    },
                    _ => DataType::Null,
                };
                Ok(BoundExpr::Index {
                    expr: Box::new(base),
                    index: IndexKey::Pos(Box::new(idx_expr)),
                    ty,
                })
            }
            AccessExpr::Subscript(Subscript::Slice {
                lower_bound,
                upper_bound,
                ..
            }) => {
                let lo = lower_bound
                    .as_ref()
                    .map(|e| self.bind_expr(e, scope))
                    .transpose()?
                    .map(Box::new);
                let hi = upper_bound
                    .as_ref()
                    .map(|e| self.bind_expr(e, scope))
                    .transpose()?
                    .map(Box::new);
                let ty = base.data_type();
                Ok(BoundExpr::Index {
                    expr: Box::new(base),
                    index: IndexKey::Slice(lo, hi),
                    ty,
                })
            }
            other => Err(EngineError::Plan(format!(
                "unsupported field/index access: {other}"
            ))),
        }
    }
}

fn struct_field_expr(base: BoundExpr, fname: &str) -> Result<BoundExpr, EngineError> {
    let ty = match base.data_type() {
        DataType::Struct(fields) => fields
            .iter()
            .find(|f| f.name() == fname)
            .map(|f| f.data_type().clone())
            .ok_or_else(|| EngineError::Plan(format!("struct has no field '{fname}'")))?,
        DataType::Map(f, _) => match f.data_type() {
            DataType::Struct(fs) if fs.len() >= 2 => fs[1].data_type().clone(),
            _ => DataType::Null,
        },
        other => {
            return Err(EngineError::Plan(format!(
                "cannot access field '{fname}' on type {other}"
            )));
        }
    };
    Ok(BoundExpr::Index {
        expr: Box::new(base),
        index: IndexKey::Field(fname.to_string()),
        ty,
    })
}

fn cast_if_needed(e: BoundExpr, target: &DataType) -> BoundExpr {
    let dt = e.data_type();
    if &dt == target || matches!(dt, DataType::Null) || matches!(target, DataType::Null) {
        e
    } else {
        BoundExpr::Cast {
            expr: Box::new(e),
            ty: target.clone(),
            try_cast: false,
        }
    }
}

fn ensure_boolean(e: &BoundExpr, context: &str) -> Result<(), EngineError> {
    match e.data_type() {
        DataType::Boolean | DataType::Null => Ok(()),
        other => Err(EngineError::Plan(format!(
            "{context} expects a boolean expression, got {other}"
        ))),
    }
}

fn extract_escape_char(esc: &Option<ast::ValueWithSpan>) -> Result<Option<char>, EngineError> {
    let Some(v) = esc else {
        return Ok(None);
    };
    let s = match &v.value {
        Value::SingleQuotedString(s)
        | Value::DoubleQuotedString(s)
        | Value::EscapedStringLiteral(s) => s.as_str(),
        _ => {
            return Err(EngineError::Plan(
                "LIKE ESCAPE must be a single-character string literal".into(),
            ));
        }
    };
    let mut chars = s.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Ok(Some(c)),
        _ => Err(EngineError::Plan(
            "LIKE ESCAPE must be a single character".into(),
        )),
    }
}

fn build_between(
    e: BoundExpr,
    low: BoundExpr,
    high: BoundExpr,
    negated: bool,
) -> Result<BoundExpr, EngineError> {
    let c1 = coerce_comparison(&e.data_type(), &low.data_type())?;
    let common = coerce_comparison(&c1, &high.data_type())?;
    Ok(BoundExpr::Between {
        expr: Box::new(cast_if_needed(e, &common)),
        low: Box::new(cast_if_needed(low, &common)),
        high: Box::new(cast_if_needed(high, &common)),
        negated,
    })
}

fn build_in_list(
    e: BoundExpr,
    list: Vec<BoundExpr>,
    negated: bool,
) -> Result<BoundExpr, EngineError> {
    let mut common = e.data_type();
    for item in &list {
        common = coerce_comparison(&common, &item.data_type())?;
    }
    let expr = cast_if_needed(e, &common);
    let coerced: Vec<BoundExpr> = list
        .into_iter()
        .map(|item| cast_if_needed(item, &common))
        .collect();
    Ok(BoundExpr::InList {
        expr: Box::new(expr),
        list: coerced,
        negated,
    })
}

fn build_case(
    operand: Option<BoundExpr>,
    when_then: Vec<(BoundExpr, BoundExpr)>,
    else_expr: Option<BoundExpr>,
) -> Result<BoundExpr, EngineError> {
    let mut ty = DataType::Null;
    for (_, t) in &when_then {
        ty = coerce_common(&ty, &t.data_type());
    }
    if let Some(ref el) = else_expr {
        ty = coerce_common(&ty, &el.data_type());
    }
    match operand {
        None => {
            for (w, _) in &when_then {
                ensure_boolean(w, "CASE WHEN")?;
            }
            Ok(BoundExpr::Case {
                operand: None,
                when_then,
                else_expr: else_expr.map(Box::new),
                ty,
            })
        }
        Some(op) => {
            let mut cmp_ty = op.data_type();
            for (w, _) in &when_then {
                cmp_ty = coerce_comparison(&cmp_ty, &w.data_type())?;
            }
            let op = cast_if_needed(op, &cmp_ty);
            let wt = when_then
                .into_iter()
                .map(|(w, t)| (cast_if_needed(w, &cmp_ty), t))
                .collect();
            Ok(BoundExpr::Case {
                operand: Some(Box::new(op)),
                when_then: wt,
                else_expr: else_expr.map(Box::new),
                ty,
            })
        }
    }
}

fn build_unary(op: &UnaryOperator, e: BoundExpr) -> Result<BoundExpr, EngineError> {
    match op {
        UnaryOperator::Plus => Ok(e),
        UnaryOperator::Minus => {
            let dt = e.data_type();
            let ty = match &dt {
                DataType::Null
                | DataType::Int8
                | DataType::Int16
                | DataType::Int32
                | DataType::Int64
                | DataType::Float32
                | DataType::Float64
                | DataType::Decimal128(..)
                | DataType::Interval(_) => dt,
                DataType::UInt8 | DataType::UInt16 | DataType::UInt32 => DataType::Int64,
                DataType::UInt64 => DataType::Decimal128(20, 0),
                other => {
                    return Err(EngineError::Plan(format!(
                        "cannot negate expression of type {other}"
                    )));
                }
            };
            Ok(BoundExpr::Unary {
                op: UnOp::Neg,
                expr: Box::new(e),
                ty,
            })
        }
        UnaryOperator::Not => {
            ensure_boolean(&e, "NOT")?;
            Ok(BoundExpr::Unary {
                op: UnOp::Not,
                expr: Box::new(e),
                ty: DataType::Boolean,
            })
        }
        other => Err(EngineError::Plan(format!(
            "unsupported unary operator: {other}"
        ))),
    }
}

fn build_binary(l: BoundExpr, op: &BinaryOperator, r: BoundExpr) -> Result<BoundExpr, EngineError> {
    let (lt, rt) = (l.data_type(), r.data_type());
    match op {
        BinaryOperator::Plus
        | BinaryOperator::Minus
        | BinaryOperator::Multiply
        | BinaryOperator::Divide
        | BinaryOperator::Modulo => {
            let bop = match op {
                BinaryOperator::Plus => BinOp::Add,
                BinaryOperator::Minus => BinOp::Sub,
                BinaryOperator::Multiply => BinOp::Mul,
                BinaryOperator::Divide => BinOp::Div,
                BinaryOperator::Modulo => BinOp::Mod,
                _ => unreachable!(),
            };
            let ty = arith_result_type(&lt, &rt, bop, &r)?;
            Ok(BoundExpr::Binary {
                left: Box::new(l),
                op: bop,
                right: Box::new(r),
                ty,
            })
        }
        BinaryOperator::StringConcat => Ok(BoundExpr::Binary {
            left: Box::new(l),
            op: BinOp::Concat,
            right: Box::new(r),
            ty: DataType::Utf8,
        }),
        BinaryOperator::Eq
        | BinaryOperator::NotEq
        | BinaryOperator::Lt
        | BinaryOperator::LtEq
        | BinaryOperator::Gt
        | BinaryOperator::GtEq => {
            let bop = match op {
                BinaryOperator::Eq => BinOp::Eq,
                BinaryOperator::NotEq => BinOp::Neq,
                BinaryOperator::Lt => BinOp::Lt,
                BinaryOperator::LtEq => BinOp::Lte,
                BinaryOperator::Gt => BinOp::Gt,
                BinaryOperator::GtEq => BinOp::Gte,
                _ => unreachable!(),
            };
            let common = coerce_comparison(&lt, &rt)?;
            Ok(BoundExpr::Binary {
                left: Box::new(cast_if_needed(l, &common)),
                op: bop,
                right: Box::new(cast_if_needed(r, &common)),
                ty: DataType::Boolean,
            })
        }
        BinaryOperator::And | BinaryOperator::Or => {
            let label = if matches!(op, BinaryOperator::And) {
                "AND"
            } else {
                "OR"
            };
            ensure_boolean(&l, label)?;
            ensure_boolean(&r, label)?;
            Ok(BoundExpr::Binary {
                left: Box::new(l),
                op: if matches!(op, BinaryOperator::And) {
                    BinOp::And
                } else {
                    BinOp::Or
                },
                right: Box::new(r),
                ty: DataType::Boolean,
            })
        }
        other => Err(EngineError::Plan(format!(
            "unsupported binary operator: {other}"
        ))),
    }
}

fn arith_result_type(
    lt: &DataType,
    rt: &DataType,
    op: BinOp,
    r_expr: &BoundExpr,
) -> Result<DataType, EngineError> {
    if matches!(op, BinOp::Add | BinOp::Sub) {
        if matches!(lt, DataType::Date32) && is_integer(rt) {
            return Ok(DataType::Date32);
        }
        if matches!(lt, DataType::Date32) && matches!(rt, DataType::Interval(_)) {
            if let BoundExpr::Lit(Val::Interval(iv), _) = r_expr
                && iv.nanos != 0
            {
                return Ok(DataType::Timestamp(TimeUnit::Microsecond, None));
            }
            return Ok(DataType::Date32);
        }
        if matches!(lt, DataType::Timestamp(..)) && matches!(rt, DataType::Interval(_)) {
            return Ok(lt.clone());
        }
    }
    let coerced = coerce_numeric(lt, rt)
        .ok_or_else(|| EngineError::Plan(format!("cannot apply arithmetic to {lt} and {rt}")))?;
    if let DataType::Decimal128(p, s) = coerced {
        let (p1, s1) = decimal_ps(lt).unwrap_or((p, s));
        let (p2, s2) = decimal_ps(rt).unwrap_or((p, s));
        let (np, ns) = match op {
            BinOp::Add | BinOp::Sub => {
                let ns = s1.max(s2);
                let int_d = (p1 as i16 - s1 as i16).max(p2 as i16 - s2 as i16).max(0);
                (((int_d + i16::from(ns) + 1).min(38)) as u8, ns)
            }
            BinOp::Mul => {
                let ns = s1.saturating_add(s2).min(38);
                (((p1 as u16 + p2 as u16 + 1).min(38)) as u8, ns)
            }
            BinOp::Div => {
                let ns = s1.clamp(6, 38);
                (38, ns)
            }
            BinOp::Mod => {
                let ns = s1.max(s2);
                (p1.max(p2).min(38), ns)
            }
            _ => (p, s),
        };
        return Ok(DataType::Decimal128(np, ns));
    }
    Ok(coerced)
}

fn decimal_ps(dt: &DataType) -> Option<(u8, i8)> {
    match dt {
        DataType::Decimal128(p, s) => Some((*p, *s)),
        DataType::Int8 | DataType::UInt8 => Some((3, 0)),
        DataType::Int16 | DataType::UInt16 => Some((5, 0)),
        DataType::Int32 | DataType::UInt32 => Some((10, 0)),
        DataType::Int64 | DataType::UInt64 => Some((20, 0)),
        _ => None,
    }
}

fn bind_value(v: &Value) -> Result<BoundExpr, EngineError> {
    match v {
        Value::Null => Ok(BoundExpr::Lit(Val::Null, DataType::Null)),
        Value::Boolean(b) => Ok(BoundExpr::Lit(Val::Bool(*b), DataType::Boolean)),
        Value::SingleQuotedString(s)
        | Value::DoubleQuotedString(s)
        | Value::EscapedStringLiteral(s)
        | Value::TripleSingleQuotedString(s)
        | Value::TripleDoubleQuotedString(s) => {
            Ok(BoundExpr::Lit(Val::Str(s.clone()), DataType::Utf8))
        }
        Value::DollarQuotedString(d) => {
            Ok(BoundExpr::Lit(Val::Str(d.value.clone()), DataType::Utf8))
        }
        Value::Number(s, _) => {
            if !s.contains(['.', 'e', 'E']) {
                if let Ok(i) = s.parse::<i64>() {
                    return Ok(BoundExpr::Lit(Val::I64(i), DataType::Int64));
                }
                if let Ok(u) = s.parse::<u64>() {
                    return Ok(BoundExpr::Lit(Val::U64(u), DataType::UInt64));
                }
                if let Ok(d) = s.parse::<i128>()
                    && check_decimal_precision(d, 38, 0).is_ok()
                {
                    return Ok(BoundExpr::Lit(
                        Val::Decimal128(d, 38, 0),
                        DataType::Decimal128(38, 0),
                    ));
                }
            }
            let f = s
                .parse::<f64>()
                .map_err(|_| EngineError::Plan(format!("invalid numeric literal '{s}'")))?;
            Ok(BoundExpr::Lit(Val::F64(f), DataType::Float64))
        }
        other => Err(EngineError::Plan(format!(
            "unsupported literal value: {other}"
        ))),
    }
}

fn bind_typed_string(dt: &ast::DataType, raw: &str) -> Result<BoundExpr, EngineError> {
    let s = raw.trim_matches('\'');
    let ty = parse_sql_type(dt)?;
    match ty {
        DataType::Date32 => Ok(BoundExpr::Lit(
            Val::Date32(parse_date32(s)?),
            DataType::Date32,
        )),
        DataType::Time64(u) => {
            let ns = parse_time64_nanos(s)?;
            let v = match u {
                TimeUnit::Microsecond => ns / 1_000,
                _ => ns,
            };
            Ok(BoundExpr::Lit(Val::Time64(v, u), DataType::Time64(u)))
        }
        DataType::Timestamp(u, tz) => {
            let (us, has_tz) = parse_timestamp_micros(s)?;
            let tz_out = tz.or_else(|| has_tz.then(|| Arc::from("UTC")));
            let v = match u {
                TimeUnit::Second => us.div_euclid(1_000_000),
                TimeUnit::Millisecond => us.div_euclid(1_000),
                TimeUnit::Microsecond => us,
                TimeUnit::Nanosecond => us.saturating_mul(1_000),
            };
            Ok(BoundExpr::Lit(
                Val::Timestamp(v, u, tz_out.clone()),
                DataType::Timestamp(u, tz_out),
            ))
        }
        other => {
            let v = crate::sql::value::cast_val(&Val::Str(s.to_string()), &other, false)?;
            Ok(BoundExpr::Lit(v, other))
        }
    }
}

fn bind_interval(iv: &ast::Interval) -> Result<BoundExpr, EngineError> {
    let raw = iv.value.to_string();
    let s = raw.trim_matches('\'').trim();
    let (mut months, mut days, mut nanos) = (0i32, 0i32, 0i64);
    if let Some(unit) = &iv.leading_field {
        let n: f64 = s
            .parse()
            .map_err(|_| EngineError::Plan(format!("invalid interval '{s}'")))?;
        apply_interval_unit(n, unit, &mut months, &mut days, &mut nanos)?;
    } else {
        let parts: Vec<&str> = s.split_whitespace().collect();
        if parts.is_empty() || !parts.len().is_multiple_of(2) {
            return Err(EngineError::Plan(format!("invalid interval '{s}'")));
        }
        let mut i = 0;
        while i + 1 < parts.len() {
            let n: f64 = parts[i]
                .parse()
                .map_err(|_| EngineError::Plan(format!("invalid interval '{s}'")))?;
            let u = parts[i + 1].to_ascii_lowercase();
            let unit = match u.trim_end_matches('s') {
                "year" => DateTimeField::Year,
                "month" => DateTimeField::Month,
                "week" => DateTimeField::Weeks,
                "day" => DateTimeField::Day,
                "hour" => DateTimeField::Hour,
                "minute" => DateTimeField::Minute,
                "second" => DateTimeField::Second,
                "millisecond" => DateTimeField::Millisecond,
                "microsecond" => DateTimeField::Microsecond,
                _ => return Err(EngineError::Plan(format!("unknown interval unit '{u}'"))),
            };
            apply_interval_unit(n, &unit, &mut months, &mut days, &mut nanos)?;
            i += 2;
        }
    }
    Ok(BoundExpr::Lit(
        Val::Interval(IntervalVal {
            months,
            days,
            nanos,
        }),
        DataType::Interval(arrow_schema::IntervalUnit::MonthDayNano),
    ))
}

fn checked_interval_i32(n: f64, mult: i64, label: &str) -> Result<i32, EngineError> {
    if !n.is_finite() || n.fract() != 0.0 {
        return Err(EngineError::Plan(format!(
            "interval {label} must be a whole number"
        )));
    }
    let val = n * (mult as f64);
    if !val.is_finite() || val < f64::from(i32::MIN) || val > f64::from(i32::MAX) {
        return Err(EngineError::Plan(format!("interval {label} out of range")));
    }
    Ok(val as i32)
}

fn checked_interval_nanos(n: f64, mult: f64, label: &str) -> Result<i64, EngineError> {
    if !n.is_finite() {
        return Err(EngineError::Plan(format!("interval {label} out of range")));
    }
    let val = (n * mult).round();
    if !val.is_finite() || val < i64::MIN as f64 || val >= 9223372036854775808.0 {
        return Err(EngineError::Plan(format!("interval {label} out of range")));
    }
    Ok(val as i64)
}

fn apply_interval_unit(
    n: f64,
    unit: &DateTimeField,
    months: &mut i32,
    days: &mut i32,
    nanos: &mut i64,
) -> Result<(), EngineError> {
    match unit {
        DateTimeField::Year | DateTimeField::Years => {
            let add = checked_interval_i32(n, 12, "years")?;
            *months = months
                .checked_add(add)
                .ok_or_else(|| EngineError::Plan("interval months overflow".into()))?;
        }
        DateTimeField::Month | DateTimeField::Months => {
            let add = checked_interval_i32(n, 1, "months")?;
            *months = months
                .checked_add(add)
                .ok_or_else(|| EngineError::Plan("interval months overflow".into()))?;
        }
        DateTimeField::Week(_) | DateTimeField::Weeks => {
            let add = checked_interval_i32(n, 7, "weeks")?;
            *days = days
                .checked_add(add)
                .ok_or_else(|| EngineError::Plan("interval days overflow".into()))?;
        }
        DateTimeField::Day | DateTimeField::Days => {
            let add = checked_interval_i32(n, 1, "days")?;
            *days = days
                .checked_add(add)
                .ok_or_else(|| EngineError::Plan("interval days overflow".into()))?;
        }
        DateTimeField::Hour | DateTimeField::Hours => {
            let add = checked_interval_nanos(n, 3_600_000_000_000.0, "hours")?;
            *nanos = nanos
                .checked_add(add)
                .ok_or_else(|| EngineError::Plan("interval nanoseconds overflow".into()))?;
        }
        DateTimeField::Minute | DateTimeField::Minutes => {
            let add = checked_interval_nanos(n, 60_000_000_000.0, "minutes")?;
            *nanos = nanos
                .checked_add(add)
                .ok_or_else(|| EngineError::Plan("interval nanoseconds overflow".into()))?;
        }
        DateTimeField::Second | DateTimeField::Seconds => {
            let add = checked_interval_nanos(n, 1_000_000_000.0, "seconds")?;
            *nanos = nanos
                .checked_add(add)
                .ok_or_else(|| EngineError::Plan("interval nanoseconds overflow".into()))?;
        }
        DateTimeField::Millisecond | DateTimeField::Milliseconds => {
            let add = checked_interval_nanos(n, 1_000_000.0, "milliseconds")?;
            *nanos = nanos
                .checked_add(add)
                .ok_or_else(|| EngineError::Plan("interval nanoseconds overflow".into()))?;
        }
        DateTimeField::Microsecond | DateTimeField::Microseconds => {
            let add = checked_interval_nanos(n, 1_000.0, "microseconds")?;
            *nanos = nanos
                .checked_add(add)
                .ok_or_else(|| EngineError::Plan("interval nanoseconds overflow".into()))?;
        }
        other => {
            return Err(EngineError::Plan(format!(
                "unsupported interval unit {other}"
            )));
        }
    }
    Ok(())
}

fn parse_sql_type(dt: &ast::DataType) -> Result<DataType, EngineError> {
    use ast::DataType as S;
    match dt {
        S::Boolean | S::Bool => Ok(DataType::Boolean),
        S::TinyInt(_) => Ok(DataType::Int8),
        S::SmallInt(_) | S::Int16 | S::Int2(_) => Ok(DataType::Int16),
        S::Int(_) | S::Integer(_) | S::Int32 | S::Int4(_) => Ok(DataType::Int32),
        S::BigInt(_) | S::Int64 | S::Int8(_) => Ok(DataType::Int64),
        S::TinyIntUnsigned(_) | S::UTinyInt | S::UInt8 => Ok(DataType::UInt8),
        S::SmallIntUnsigned(_) | S::USmallInt | S::UInt16 => Ok(DataType::UInt16),
        S::IntUnsigned(_) | S::IntegerUnsigned(_) | S::UInt32 | S::UnsignedInteger => {
            Ok(DataType::UInt32)
        }
        S::BigIntUnsigned(_) | S::UBigInt | S::UInt64 => Ok(DataType::UInt64),
        S::Float(_) | S::Real | S::Float4 | S::Float32 => Ok(DataType::Float32),
        S::Double(_) | S::DoublePrecision | S::Float8 | S::Float64 => Ok(DataType::Float64),
        S::Decimal(info) | S::Numeric(info) | S::Dec(info) => match info {
            ast::ExactNumberInfo::None => Ok(DataType::Decimal128(38, 10)),
            ast::ExactNumberInfo::Precision(p) => {
                if *p == 0 || *p > 38 {
                    return Err(EngineError::Plan(format!(
                        "DECIMAL precision {p} must be between 1 and 38"
                    )));
                }
                Ok(DataType::Decimal128(*p as u8, 0))
            }
            ast::ExactNumberInfo::PrecisionAndScale(p, s) => {
                if *p == 0 || *p > 38 {
                    return Err(EngineError::Plan(format!(
                        "DECIMAL precision {p} must be between 1 and 38"
                    )));
                }
                if *s < 0 || *s > *p as i64 {
                    return Err(EngineError::Plan(format!(
                        "DECIMAL scale {s} must be between 0 and precision {p}"
                    )));
                }
                Ok(DataType::Decimal128(*p as u8, *s as i8))
            }
        },
        S::Varchar(_)
        | S::Char(_)
        | S::Character(_)
        | S::CharacterVarying(_)
        | S::Text
        | S::String(_) => Ok(DataType::Utf8),
        S::Binary(_) | S::Varbinary(_) | S::Bytea | S::Blob(_) => Ok(DataType::Binary),
        S::Date | S::Date32 => Ok(DataType::Date32),
        S::Time(_, _) => Ok(DataType::Time64(TimeUnit::Microsecond)),
        S::Timestamp(_, tz) => {
            let zone = match tz {
                ast::TimezoneInfo::WithTimeZone | ast::TimezoneInfo::Tz => Some(Arc::from("UTC")),
                _ => None,
            };
            Ok(DataType::Timestamp(TimeUnit::Microsecond, zone))
        }
        S::Custom(name, _) => match name.to_string().to_ascii_lowercase().as_str() {
            "int" | "integer" | "int4" => Ok(DataType::Int32),
            "bigint" | "int8" | "int64" => Ok(DataType::Int64),
            "uint64" | "ubigint" => Ok(DataType::UInt64),
            "double" | "float64" | "float8" => Ok(DataType::Float64),
            "float" | "float32" | "float4" => Ok(DataType::Float32),
            "text" | "varchar" | "string" => Ok(DataType::Utf8),
            "bool" | "boolean" => Ok(DataType::Boolean),
            "date" => Ok(DataType::Date32),
            "timestamp" => Ok(DataType::Timestamp(TimeUnit::Microsecond, None)),
            "timestamptz" | "timestamp_tz" => Ok(DataType::Timestamp(
                TimeUnit::Microsecond,
                Some(Arc::from("UTC")),
            )),
            other => Err(EngineError::Plan(format!("unsupported type '{other}'"))),
        },
        other => Err(EngineError::Plan(format!("unsupported type '{other}'"))),
    }
}

fn expand_select_items(
    items: &[SelectItem],
    scope: &Scope,
) -> Result<Vec<(Expr, Option<String>)>, EngineError> {
    let mut out = Vec::new();
    for item in items {
        match item {
            SelectItem::UnnamedExpr(e) => out.push((e.clone(), None)),
            SelectItem::ExprWithAlias { expr, alias } => {
                out.push((expr.clone(), Some(alias.value.clone())));
            }
            SelectItem::ExprWithAliases { expr, aliases } => {
                out.push((expr.clone(), aliases.first().map(|a| a.value.clone())));
            }
            SelectItem::Wildcard(opts) => {
                check_wildcard_options(opts)?;
                for c in &scope.cols {
                    let e = match &c.qualifier {
                        Some(q) => Expr::CompoundIdentifier(vec![
                            Ident::new(q.clone()),
                            Ident::new(c.name.clone()),
                        ]),
                        None => Expr::Identifier(Ident::new(c.name.clone())),
                    };
                    out.push((e, Some(c.name.clone())));
                }
            }
            SelectItem::QualifiedWildcard(kind, opts) => {
                check_wildcard_options(opts)?;
                let qual = match kind {
                    ast::SelectItemQualifiedWildcardKind::ObjectName(n) => object_name_str(n),
                    ast::SelectItemQualifiedWildcardKind::Expr(e) => e.to_string(),
                };
                let mut matched = false;
                for c in &scope.cols {
                    if c.qualifier.as_deref() == Some(qual.as_str()) {
                        matched = true;
                        out.push((
                            Expr::CompoundIdentifier(vec![
                                Ident::new(qual.clone()),
                                Ident::new(c.name.clone()),
                            ]),
                            Some(c.name.clone()),
                        ));
                    }
                }
                if !matched {
                    return Err(EngineError::Plan(format!("table '{qual}' not found")));
                }
            }
        }
    }
    Ok(out)
}

fn check_wildcard_options(opts: &ast::WildcardAdditionalOptions) -> Result<(), EngineError> {
    if opts.opt_exclude.is_some()
        || opts.opt_except.is_some()
        || opts.opt_replace.is_some()
        || opts.opt_rename.is_some()
        || opts.opt_ilike.is_some()
    {
        return Err(EngineError::Plan(
            "wildcard modifiers (EXCLUDE, EXCEPT, REPLACE, RENAME, ILIKE) are not supported".into(),
        ));
    }
    Ok(())
}

fn unwrap_unnest(e: &Expr) -> (&Expr, bool) {
    if let Expr::Function(f) = e
        && f.over.is_none()
        && f.name.to_string().eq_ignore_ascii_case("unnest")
        && let Some(inner) = func_arg_exprs(&f.args).into_iter().next()
    {
        return (inner, true);
    }
    (e, false)
}

fn resolve_group_by_expr(
    ge: &Expr,
    scope: &Scope,
    expanded: &[(Expr, Option<String>)],
    aliases: &HashMap<String, Expr>,
) -> Result<Expr, EngineError> {
    if let Expr::Value(v) = ge
        && let Value::Number(s, _) = &v.value
        && !s.contains(['.', 'e', 'E'])
    {
        let pos = s
            .parse::<usize>()
            .ok()
            .filter(|&p| p >= 1 && p <= expanded.len());
        let Some(pos) = pos else {
            return Err(EngineError::Plan(format!(
                "GROUP BY position {s} is out of range (1..={})",
                expanded.len()
            )));
        };
        return Ok(expanded[pos - 1].0.clone());
    }
    // Standard SQL: input table columns take precedence over SELECT output aliases in GROUP BY.
    if let Expr::Identifier(id) = ge
        && scope.resolve_unqualified(&id.value)?.is_none()
        && let Some(target) = aliases.get(&id.value)
    {
        return Ok(target.clone());
    }
    Ok(ge.clone())
}

fn substitute_having_aliases(
    expr: &Expr,
    input_scope: &Scope,
    aliases: &HashMap<String, Expr>,
) -> Expr {
    match expr {
        Expr::Identifier(id) => {
            if input_scope
                .resolve_unqualified(&id.value)
                .ok()
                .flatten()
                .is_none()
                && let Some(target) = aliases.get(&id.value)
            {
                return target.clone();
            }
            expr.clone()
        }
        Expr::Nested(inner) => Expr::Nested(Box::new(substitute_having_aliases(
            inner,
            input_scope,
            aliases,
        ))),
        Expr::BinaryOp { left, op, right } => Expr::BinaryOp {
            left: Box::new(substitute_having_aliases(left, input_scope, aliases)),
            op: op.clone(),
            right: Box::new(substitute_having_aliases(right, input_scope, aliases)),
        },
        Expr::UnaryOp { op, expr: inner } => Expr::UnaryOp {
            op: *op,
            expr: Box::new(substitute_having_aliases(inner, input_scope, aliases)),
        },
        _ => expr.clone(),
    }
}

fn apply_column_aliases(
    plan: Plan,
    mut scope: Scope,
    aliases: &[ast::TableAliasColumnDef],
    qual: Option<&str>,
) -> Result<(Plan, Scope), EngineError> {
    if aliases.len() > scope.cols.len() {
        return Err(EngineError::Plan(format!(
            "table alias has {} column names, but table has only {} columns",
            aliases.len(),
            scope.cols.len()
        )));
    }
    let mut fields = Vec::with_capacity(scope.cols.len());
    let mut exprs = Vec::with_capacity(scope.cols.len());
    for (i, c) in scope.cols.iter_mut().enumerate() {
        if let Some(a) = aliases.get(i) {
            c.name = a.name.value.clone();
        }
        c.qualifier = qual.map(str::to_string);
        fields.push(Field::new(&c.name, c.ty.clone(), true));
        exprs.push(BoundExpr::Col(i, c.ty.clone()));
    }
    let schema = Arc::new(Schema::new(fields));
    Ok((
        Plan::Project {
            input: Box::new(plan),
            exprs,
            schema,
        },
        scope,
    ))
}

fn align_plan_types(plan: Plan, target: &SchemaRef) -> Plan {
    let cur = plan.schema();
    if cur
        .fields()
        .iter()
        .zip(target.fields())
        .all(|(a, b)| a.data_type() == b.data_type() && a.name() == b.name())
    {
        return plan;
    }
    let exprs: Vec<BoundExpr> = cur
        .fields()
        .iter()
        .zip(target.fields())
        .enumerate()
        .map(|(i, (a, b))| {
            let col = BoundExpr::Col(i, a.data_type().clone());
            if a.data_type() == b.data_type() {
                col
            } else {
                BoundExpr::Cast {
                    expr: Box::new(col),
                    ty: b.data_type().clone(),
                    try_cast: false,
                }
            }
        })
        .collect();
    Plan::Project {
        input: Box::new(plan),
        exprs,
        schema: Arc::clone(target),
    }
}

fn cross_join(lp: Plan, mut ls: Scope, rp: Plan, rs: Scope) -> (Plan, Scope) {
    ls.cols.extend(rs.cols);
    let schema = ls.schema();
    (
        Plan::Join {
            left: Box::new(lp),
            right: Box::new(rp),
            kind: JoinKind::Cross,
            on: Vec::new(),
            filter: None,
            schema,
        },
        ls,
    )
}

fn object_name_str(name: &ast::ObjectName) -> String {
    name.0
        .iter()
        .map(|p| match p {
            ObjectNamePart::Identifier(id) => id.value.clone(),
            ObjectNamePart::Function(f) => f.name.value.clone(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn func_arg_exprs(args: &FunctionArguments) -> Vec<&Expr> {
    match args {
        FunctionArguments::List(list) => list
            .args
            .iter()
            .filter_map(|a| match a {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(e))
                | FunctionArg::Named {
                    arg: FunctionArgExpr::Expr(e),
                    ..
                } => Some(e),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn opt_bool(arg: &Option<Expr>, default: bool) -> bool {
    match arg {
        None => default,
        Some(Expr::Value(v)) => match &v.value {
            Value::Boolean(b) => *b,
            Value::Number(s, _) => s != "0",
            Value::SingleQuotedString(s) => !s.eq_ignore_ascii_case("false"),
            _ => default,
        },
        Some(Expr::Identifier(id)) => !id.value.eq_ignore_ascii_case("false"),
        _ => default,
    }
}

fn eval_const_usize(expr: &Expr, label: &str) -> Result<usize, EngineError> {
    match expr {
        Expr::Value(v) => match &v.value {
            Value::Number(s, _) => s
                .parse::<usize>()
                .map_err(|_| EngineError::Plan(format!("{label} must be a non-negative integer"))),
            _ => Err(EngineError::Plan(format!(
                "{label} must be a non-negative integer"
            ))),
        },
        Expr::Nested(inner) => eval_const_usize(inner, label),
        _ => Err(EngineError::Plan(format!(
            "{label} must be a constant non-negative integer"
        ))),
    }
}

fn convert_frame_bound(b: &AstFrameBound) -> Result<FrameBound, EngineError> {
    match b {
        AstFrameBound::CurrentRow => Ok(FrameBound::CurrentRow),
        AstFrameBound::Preceding(None) => Ok(FrameBound::UnboundedPreceding),
        AstFrameBound::Following(None) => Ok(FrameBound::UnboundedFollowing),
        AstFrameBound::Preceding(Some(e)) => Ok(FrameBound::Preceding(eval_const_usize(
            e,
            "ROWS PRECEDING",
        )? as u64)),
        AstFrameBound::Following(Some(e)) => Ok(FrameBound::Following(eval_const_usize(
            e,
            "ROWS FOLLOWING",
        )? as u64)),
    }
}

fn expr_has_agg(e: &Expr) -> bool {
    match e {
        Expr::Function(f) => {
            if f.over.is_some() {
                return false;
            }
            if is_agg_name(&f.name.to_string().to_ascii_lowercase()) {
                return true;
            }
            func_arg_exprs(&f.args).into_iter().any(expr_has_agg)
        }
        Expr::BinaryOp { left, right, .. }
        | Expr::IsDistinctFrom(left, right)
        | Expr::IsNotDistinctFrom(left, right) => expr_has_agg(left) || expr_has_agg(right),
        Expr::UnaryOp { expr: x, .. }
        | Expr::Nested(x)
        | Expr::Cast { expr: x, .. }
        | Expr::IsNull(x)
        | Expr::IsNotNull(x)
        | Expr::IsTrue(x)
        | Expr::IsFalse(x)
        | Expr::IsNotTrue(x)
        | Expr::IsNotFalse(x)
        | Expr::Extract { expr: x, .. } => expr_has_agg(x),
        Expr::Between {
            expr: x, low, high, ..
        } => expr_has_agg(x) || expr_has_agg(low) || expr_has_agg(high),
        Expr::InList { expr: x, list, .. } => expr_has_agg(x) || list.iter().any(expr_has_agg),
        Expr::Like {
            expr: x, pattern, ..
        }
        | Expr::ILike {
            expr: x, pattern, ..
        } => expr_has_agg(x) || expr_has_agg(pattern),
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            operand.as_deref().is_some_and(expr_has_agg)
                || conditions
                    .iter()
                    .any(|cw| expr_has_agg(&cw.condition) || expr_has_agg(&cw.result))
                || else_result.as_deref().is_some_and(expr_has_agg)
        }
        Expr::CompoundFieldAccess { root, .. } => expr_has_agg(root),
        _ => false,
    }
}

fn order_by_has_agg(ob: &ast::OrderBy) -> bool {
    match &ob.kind {
        OrderByKind::Expressions(es) => es.iter().any(|o| expr_has_agg(&o.expr)),
        OrderByKind::All(_) => false,
    }
}

fn expr_has_window(e: &Expr) -> bool {
    match e {
        Expr::Function(f) => {
            f.over.is_some() || func_arg_exprs(&f.args).into_iter().any(expr_has_window)
        }
        Expr::BinaryOp { left, right, .. } => expr_has_window(left) || expr_has_window(right),
        Expr::UnaryOp { expr: x, .. }
        | Expr::Nested(x)
        | Expr::Cast { expr: x, .. }
        | Expr::IsNull(x)
        | Expr::IsNotNull(x) => expr_has_window(x),
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            operand.as_deref().is_some_and(expr_has_window)
                || conditions
                    .iter()
                    .any(|cw| expr_has_window(&cw.condition) || expr_has_window(&cw.result))
                || else_result.as_deref().is_some_and(expr_has_window)
        }
        _ => false,
    }
}

fn order_by_has_window(ob: &ast::OrderBy) -> bool {
    match &ob.kind {
        OrderByKind::Expressions(es) => es.iter().any(|o| expr_has_window(&o.expr)),
        OrderByKind::All(_) => false,
    }
}

fn expr_col_name(e: &Expr) -> Option<String> {
    match e {
        Expr::Identifier(id) => Some(id.value.clone()),
        Expr::CompoundIdentifier(parts) => parts.last().map(|p| p.value.clone()),
        Expr::Nested(inner) => expr_col_name(inner),
        _ => None,
    }
}

fn expr_qualifier(e: &Expr, scope: &Scope) -> Option<String> {
    match e {
        Expr::Identifier(id) => scope
            .resolve_unqualified(&id.value)
            .ok()
            .flatten()
            .and_then(|(_, c)| c.qualifier.clone()),
        Expr::CompoundIdentifier(parts) if parts.len() >= 2 => Some(parts[0].value.clone()),
        Expr::Nested(inner) => expr_qualifier(inner, scope),
        _ => None,
    }
}

/// Top-level output column name when no explicit `AS alias` was given.
fn select_output_name(e: &Expr, scope: &Scope) -> String {
    match e {
        Expr::Identifier(id) => id.value.clone(),
        Expr::CompoundIdentifier(parts) => parts
            .last()
            .map(|p| p.value.clone())
            .unwrap_or_else(|| e.to_string()),
        Expr::Nested(inner) => select_output_name(inner, scope),
        other => expr_display_name(other, scope),
    }
}

/// Qualified expression name matching DataFusion's schema_name convention (e.g.
/// `sales.units + Int64(1)`, `Int64(2) * Int64(3)`, `sum(sales.units)`,
/// `sum(t.x) ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING`).
fn expr_display_name(e: &Expr, scope: &Scope) -> String {
    match e {
        Expr::Identifier(id) => {
            if let Ok(Some((_, c))) = scope.resolve_unqualified(&id.value)
                && let Some(ref q) = c.qualifier
            {
                return format!("{q}.{}", c.name);
            }
            id.value.clone()
        }
        Expr::CompoundIdentifier(parts) => parts
            .iter()
            .map(|p| p.value.as_str())
            .collect::<Vec<_>>()
            .join("."),
        Expr::Value(v) => match bind_value(&v.value) {
            Ok(BoundExpr::Lit(val, _)) => val.display_expr_literal(),
            _ => v.to_string(),
        },
        Expr::Nested(inner) => expr_display_name(inner, scope),
        Expr::BinaryOp { left, op, right } => format!(
            "{} {} {}",
            expr_display_name(left, scope),
            op,
            expr_display_name(right, scope)
        ),
        Expr::UnaryOp { op, expr: inner } => {
            format!("{op}{}", expr_display_name(inner, scope))
        }
        Expr::Function(f) => {
            let fname = f.name.to_string().to_ascii_lowercase();
            let args_str = match &f.args {
                FunctionArguments::List(list) => list
                    .args
                    .iter()
                    .map(|a| match a {
                        FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => "*".to_string(),
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(e))
                        | FunctionArg::Named {
                            arg: FunctionArgExpr::Expr(e),
                            ..
                        } => expr_display_name(e, scope),
                        other => other.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(","),
                _ => String::new(),
            };
            let base = format!("{fname}({args_str})");
            if let Some(WindowType::WindowSpec(ws)) = &f.over {
                let frame_str = match &ws.window_frame {
                    Some(wf) => match &wf.end_bound {
                        Some(end) => format!("{} BETWEEN {} AND {}", wf.units, wf.start_bound, end),
                        None => format!("{} {}", wf.units, wf.start_bound),
                    },
                    None if ws.order_by.is_empty() => {
                        "ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING".to_string()
                    }
                    None => "RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW".to_string(),
                };
                format!("{base} {frame_str}")
            } else {
                base
            }
        }
        other => other.to_string(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    None,
    LeftOnly,
    RightOnly,
    Both,
}

fn expr_side(e: &BoundExpr, left_len: usize) -> Side {
    let mut has_l = false;
    let mut has_r = false;
    collect_cols_side(e, left_len, &mut has_l, &mut has_r);
    match (has_l, has_r) {
        (false, false) => Side::None,
        (true, false) => Side::LeftOnly,
        (false, true) => Side::RightOnly,
        (true, true) => Side::Both,
    }
}

fn collect_cols_side(e: &BoundExpr, left_len: usize, has_l: &mut bool, has_r: &mut bool) {
    visit_expr_cols(e, &mut |idx| {
        if idx < left_len {
            *has_l = true;
        } else {
            *has_r = true;
        }
    });
}

fn shift_cols(e: &BoundExpr, delta: isize) -> BoundExpr {
    remap_expr_cols(e, &|idx| (idx as isize + delta) as usize)
}

fn combine_and(mut exprs: Vec<BoundExpr>) -> Option<BoundExpr> {
    if exprs.is_empty() {
        return None;
    }
    let first = exprs.remove(0);
    Some(
        exprs
            .into_iter()
            .fold(first, |acc, next| BoundExpr::Binary {
                left: Box::new(acc),
                op: BinOp::And,
                right: Box::new(next),
                ty: DataType::Boolean,
            }),
    )
}

fn visit_expr_cols(e: &BoundExpr, f: &mut impl FnMut(usize)) {
    match e {
        BoundExpr::Col(i, _) => f(*i),
        BoundExpr::Binary { left, right, .. } | BoundExpr::IsDistinct { left, right, .. } => {
            visit_expr_cols(left, f);
            visit_expr_cols(right, f);
        }
        BoundExpr::Unary { expr, .. }
        | BoundExpr::Cast { expr, .. }
        | BoundExpr::IsNull { expr, .. }
        | BoundExpr::IsBool { expr, .. }
        | BoundExpr::InSubquery { expr, .. } => visit_expr_cols(expr, f),
        BoundExpr::Between {
            expr, low, high, ..
        } => {
            visit_expr_cols(expr, f);
            visit_expr_cols(low, f);
            visit_expr_cols(high, f);
        }
        BoundExpr::InList { expr, list, .. } => {
            visit_expr_cols(expr, f);
            for item in list {
                visit_expr_cols(item, f);
            }
        }
        BoundExpr::Like { expr, pattern, .. } => {
            visit_expr_cols(expr, f);
            visit_expr_cols(pattern, f);
        }
        BoundExpr::Case {
            operand,
            when_then,
            else_expr,
            ..
        } => {
            if let Some(op) = operand {
                visit_expr_cols(op, f);
            }
            for (w, t) in when_then {
                visit_expr_cols(w, f);
                visit_expr_cols(t, f);
            }
            if let Some(el) = else_expr {
                visit_expr_cols(el, f);
            }
        }
        BoundExpr::Func { args, .. } => {
            for a in args {
                visit_expr_cols(a, f);
            }
        }
        BoundExpr::Index { expr, index, .. } => {
            visit_expr_cols(expr, f);
            match index {
                IndexKey::Field(_) => {}
                IndexKey::Pos(p) => visit_expr_cols(p, f),
                IndexKey::Slice(a, b) => {
                    if let Some(x) = a {
                        visit_expr_cols(x, f);
                    }
                    if let Some(y) = b {
                        visit_expr_cols(y, f);
                    }
                }
            }
        }
        BoundExpr::Lit(..) | BoundExpr::ScalarSubquery { .. } | BoundExpr::Exists { .. } => {}
    }
}

fn remap_expr_cols(e: &BoundExpr, map: &impl Fn(usize) -> usize) -> BoundExpr {
    match e {
        BoundExpr::Col(i, t) => BoundExpr::Col(map(*i), t.clone()),
        BoundExpr::Lit(v, t) => BoundExpr::Lit(v.clone(), t.clone()),
        BoundExpr::Binary {
            left,
            op,
            right,
            ty,
        } => BoundExpr::Binary {
            left: Box::new(remap_expr_cols(left, map)),
            op: *op,
            right: Box::new(remap_expr_cols(right, map)),
            ty: ty.clone(),
        },
        BoundExpr::Unary { op, expr, ty } => BoundExpr::Unary {
            op: *op,
            expr: Box::new(remap_expr_cols(expr, map)),
            ty: ty.clone(),
        },
        BoundExpr::Cast { expr, ty, try_cast } => BoundExpr::Cast {
            expr: Box::new(remap_expr_cols(expr, map)),
            ty: ty.clone(),
            try_cast: *try_cast,
        },
        BoundExpr::IsNull { expr, negated } => BoundExpr::IsNull {
            expr: Box::new(remap_expr_cols(expr, map)),
            negated: *negated,
        },
        BoundExpr::IsBool {
            expr,
            target,
            negated,
        } => BoundExpr::IsBool {
            expr: Box::new(remap_expr_cols(expr, map)),
            target: *target,
            negated: *negated,
        },
        BoundExpr::IsDistinct {
            left,
            right,
            negated,
        } => BoundExpr::IsDistinct {
            left: Box::new(remap_expr_cols(left, map)),
            right: Box::new(remap_expr_cols(right, map)),
            negated: *negated,
        },
        BoundExpr::Between {
            expr,
            low,
            high,
            negated,
        } => BoundExpr::Between {
            expr: Box::new(remap_expr_cols(expr, map)),
            low: Box::new(remap_expr_cols(low, map)),
            high: Box::new(remap_expr_cols(high, map)),
            negated: *negated,
        },
        BoundExpr::InList {
            expr,
            list,
            negated,
        } => BoundExpr::InList {
            expr: Box::new(remap_expr_cols(expr, map)),
            list: list.iter().map(|x| remap_expr_cols(x, map)).collect(),
            negated: *negated,
        },
        BoundExpr::Like {
            expr,
            pattern,
            escape,
            case_insensitive,
            negated,
        } => BoundExpr::Like {
            expr: Box::new(remap_expr_cols(expr, map)),
            pattern: Box::new(remap_expr_cols(pattern, map)),
            escape: *escape,
            case_insensitive: *case_insensitive,
            negated: *negated,
        },
        BoundExpr::Case {
            operand,
            when_then,
            else_expr,
            ty,
        } => BoundExpr::Case {
            operand: operand.as_ref().map(|x| Box::new(remap_expr_cols(x, map))),
            when_then: when_then
                .iter()
                .map(|(w, t)| (remap_expr_cols(w, map), remap_expr_cols(t, map)))
                .collect(),
            else_expr: else_expr
                .as_ref()
                .map(|x| Box::new(remap_expr_cols(x, map))),
            ty: ty.clone(),
        },
        BoundExpr::Func { name, args, ty } => BoundExpr::Func {
            name: name.clone(),
            args: args.iter().map(|a| remap_expr_cols(a, map)).collect(),
            ty: ty.clone(),
        },
        BoundExpr::Index { expr, index, ty } => BoundExpr::Index {
            expr: Box::new(remap_expr_cols(expr, map)),
            index: match index {
                IndexKey::Field(f) => IndexKey::Field(f.clone()),
                IndexKey::Pos(p) => IndexKey::Pos(Box::new(remap_expr_cols(p, map))),
                IndexKey::Slice(a, b) => IndexKey::Slice(
                    a.as_ref().map(|x| Box::new(remap_expr_cols(x, map))),
                    b.as_ref().map(|x| Box::new(remap_expr_cols(x, map))),
                ),
            },
            ty: ty.clone(),
        },
        BoundExpr::ScalarSubquery { id, plan, ty } => BoundExpr::ScalarSubquery {
            id: *id,
            plan: Box::new(push_projections((**plan).clone(), None)),
            ty: ty.clone(),
        },
        BoundExpr::InSubquery {
            id,
            expr,
            plan,
            negated,
        } => BoundExpr::InSubquery {
            id: *id,
            expr: Box::new(remap_expr_cols(expr, map)),
            plan: Box::new(push_projections((**plan).clone(), None)),
            negated: *negated,
        },
        BoundExpr::Exists { id, plan, negated } => BoundExpr::Exists {
            id: *id,
            plan: Box::new(push_projections((**plan).clone(), None)),
            negated: *negated,
        },
    }
}

/// Pushes column projections down to [`Plan::Scan`] leaves so Parquet and wide CSVs
/// only read the columns the query actually touches (and zero columns for `count(*)`).
fn push_projections(plan: Plan, needed: Option<&BTreeSet<usize>>) -> Plan {
    match plan {
        Plan::Scan {
            table,
            source,
            projection: None,
            schema,
        } => {
            if let Some(cols) = needed {
                let proj: Vec<usize> = cols.iter().copied().collect();
                if proj.len() < schema.fields().len() {
                    let fields: Vec<Field> =
                        proj.iter().map(|&i| schema.field(i).clone()).collect();
                    return Plan::Scan {
                        table,
                        source,
                        projection: Some(proj),
                        schema: Arc::new(Schema::new(fields)),
                    };
                }
            }
            Plan::Scan {
                table,
                source,
                projection: None,
                schema,
            }
        }
        Plan::Project {
            input,
            exprs,
            schema,
        } => {
            let mut req = BTreeSet::new();
            for e in &exprs {
                visit_expr_cols(e, &mut |i| {
                    req.insert(i);
                });
            }
            let (new_input, remap) = push_with_remap(*input, &req);
            let new_exprs = exprs
                .into_iter()
                .map(|e| remap_expr_cols(&e, &|i| remap[&i]))
                .collect();
            Plan::Project {
                input: Box::new(new_input),
                exprs: new_exprs,
                schema,
            }
        }
        Plan::Filter { input, predicate } => {
            if let Some(parent) = needed {
                let mut req = parent.clone();
                visit_expr_cols(&predicate, &mut |i| {
                    req.insert(i);
                });
                if req.len() == parent.len() {
                    let (new_input, remap) = push_with_remap(*input, &req);
                    let new_pred = remap_expr_cols(&predicate, &|i| remap[&i]);
                    return Plan::Filter {
                        input: Box::new(new_input),
                        predicate: new_pred,
                    };
                }
            }
            let new_input = push_projections(*input, None);
            let new_pred = remap_expr_cols(&predicate, &|i| i);
            Plan::Filter {
                input: Box::new(new_input),
                predicate: new_pred,
            }
        }
        Plan::Aggregate {
            input,
            group_by,
            aggs,
            schema,
        } => {
            let mut req = BTreeSet::new();
            for g in &group_by {
                visit_expr_cols(g, &mut |i| {
                    req.insert(i);
                });
            }
            for a in &aggs {
                for arg in &a.args {
                    visit_expr_cols(arg, &mut |i| {
                        req.insert(i);
                    });
                }
                if let Some(ref f) = a.filter {
                    visit_expr_cols(f, &mut |i| {
                        req.insert(i);
                    });
                }
                for k in &a.order_by {
                    visit_expr_cols(&k.expr, &mut |i| {
                        req.insert(i);
                    });
                }
            }
            let (new_input, remap) = push_with_remap(*input, &req);
            let new_groups = group_by
                .into_iter()
                .map(|g| remap_expr_cols(&g, &|i| remap[&i]))
                .collect();
            let new_aggs = aggs
                .into_iter()
                .map(|a| AggSpec {
                    name: a.name,
                    args: a
                        .args
                        .into_iter()
                        .map(|x| remap_expr_cols(&x, &|i| remap[&i]))
                        .collect(),
                    distinct: a.distinct,
                    filter: a.filter.map(|f| remap_expr_cols(&f, &|i| remap[&i])),
                    order_by: a
                        .order_by
                        .into_iter()
                        .map(|k| SortKey {
                            expr: remap_expr_cols(&k.expr, &|i| remap[&i]),
                            desc: k.desc,
                            nulls_first: k.nulls_first,
                        })
                        .collect(),
                    return_type: a.return_type,
                })
                .collect();
            Plan::Aggregate {
                input: Box::new(new_input),
                group_by: new_groups,
                aggs: new_aggs,
                schema,
            }
        }
        Plan::Limit {
            input,
            offset,
            limit,
        } => Plan::Limit {
            input: Box::new(push_projections(*input, needed)),
            offset,
            limit,
        },
        Plan::Sort { input, keys } => Plan::Sort {
            input: Box::new(push_projections(*input, None)),
            keys,
        },
        Plan::Distinct { input } => Plan::Distinct {
            input: Box::new(push_projections(*input, None)),
        },
        Plan::Window {
            input,
            windows,
            schema,
        } => Plan::Window {
            input: Box::new(push_projections(*input, None)),
            windows,
            schema,
        },
        Plan::Unnest {
            input,
            unnest_cols,
            schema,
        } => Plan::Unnest {
            input: Box::new(push_projections(*input, None)),
            unnest_cols,
            schema,
        },
        Plan::Join {
            left,
            right,
            kind,
            on,
            filter,
            schema,
        } => Plan::Join {
            left: Box::new(push_projections(*left, None)),
            right: Box::new(push_projections(*right, None)),
            kind,
            on,
            filter,
            schema,
        },
        Plan::SetOp {
            kind,
            inputs,
            schema,
        } => Plan::SetOp {
            kind,
            inputs: inputs
                .into_iter()
                .map(|p| push_projections(p, None))
                .collect(),
            schema,
        },
        Plan::Explain {
            input,
            analyze,
            verbose,
            format,
        } => Plan::Explain {
            input: Box::new(push_projections(*input, None)),
            analyze,
            verbose,
            format,
        },
        other => other,
    }
}

/// Pushes `req` into `child` if `child` is a Scan (or Filter/Limit chain over a Scan)
/// and returns the remapping from old column indices to new column indices.
fn push_with_remap(child: Plan, req: &BTreeSet<usize>) -> (Plan, HashMap<usize, usize>) {
    let width = child.schema().fields().len();
    match child {
        Plan::Scan {
            table,
            source,
            projection: None,
            schema,
        } => {
            let proj: Vec<usize> = req.iter().copied().collect();
            let remap: HashMap<usize, usize> = proj
                .iter()
                .enumerate()
                .map(|(new_i, &old_i)| (old_i, new_i))
                .collect();
            let fields: Vec<Field> = proj.iter().map(|&i| schema.field(i).clone()).collect();
            (
                Plan::Scan {
                    table,
                    source,
                    projection: Some(proj),
                    schema: Arc::new(Schema::new(fields)),
                },
                remap,
            )
        }
        Plan::Filter { input, predicate } => {
            let mut combined = req.clone();
            visit_expr_cols(&predicate, &mut |i| {
                combined.insert(i);
            });
            let (new_in, remap) = push_with_remap(*input, &combined);
            let new_pred = remap_expr_cols(&predicate, &|i| remap[&i]);
            (
                Plan::Filter {
                    input: Box::new(new_in),
                    predicate: new_pred,
                },
                remap,
            )
        }
        Plan::Limit {
            input,
            offset,
            limit,
        } => {
            let (new_in, remap) = push_with_remap(*input, req);
            (
                Plan::Limit {
                    input: Box::new(new_in),
                    offset,
                    limit,
                },
                remap,
            )
        }
        other => {
            let identity: HashMap<usize, usize> = (0..width).map(|i| (i, i)).collect();
            (push_projections(other, None), identity)
        }
    }
}
