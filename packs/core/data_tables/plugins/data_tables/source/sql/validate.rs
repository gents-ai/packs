//! Pre-execution SQL validation: length limit, single read-only query whitelist,
//! expression nesting depth & AST node cap, iterative nested `EXPLAIN` parsing,
//! and literal size bounds on value-generating functions.
use std::ops::ControlFlow;

use sqlparser::ast::{
    BinaryOperator, DescribeAlias, Expr, FunctionArg, FunctionArgExpr, FunctionArguments, Query,
    Select, Statement, UnaryOperator, Value, Visit, Visitor,
};
use sqlparser::dialect::GenericDialect;
use sqlparser::keywords::Keyword;
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::{Token, Tokenizer};

use crate::Res;
use crate::engine::{MAX_EXPR_DEPTH, MAX_SQL_BYTES};

/// The most bytes of text one `repeat`, `lpad` or `rpad` call may build.
pub const MAX_TEXT_BYTES: i128 = 64 * 1024 * 1024;
/// The most elements one `range`, `generate_series` or `array_repeat` call may build.
pub const MAX_ELEMENTS: i128 = 20_000_000;
/// Maximum nested `EXPLAIN` prefixes permitted.
const MAX_EXPLAIN_DEPTH: usize = 16;
/// Maximum AST expression/query nodes allowed in one statement.
const MAX_AST_NODES: usize = 32_768;

const ONLY_SELECT: &str = "only SELECT queries are accepted; write the statement as a SELECT, and to save its result as a file add output";

pub fn depth_message() -> String {
    format!(
        "an expression nests more than {MAX_EXPR_DEPTH} levels deep; split it, or use IN (...) for a long list of OR conditions"
    )
}

/// Parses and validates a single read-only SQL query (or nested `EXPLAIN` of one).
pub fn parse_and_validate(sql: &str) -> Res<Statement> {
    if sql.len() > MAX_SQL_BYTES {
        return Err(format!(
            "the SQL is over {} KiB; shorten it or move literal data into a table",
            MAX_SQL_BYTES / 1024
        ));
    }
    let dialect = GenericDialect {};
    let tokens = Tokenizer::new(&dialect, sql)
        .tokenize()
        .map_err(|e| format!("the query failed: {e}"))?;
    let disallowed = {
        let meaningful: Vec<&Token> = tokens
            .iter()
            .filter(|t| !matches!(t, Token::Whitespace(_)))
            .collect();
        is_disallowed_leading_statement(&meaningful)
    };
    if disallowed {
        return Err(ONLY_SELECT.into());
    }
    let stmt = parse_with_nested_explain(&dialect, &tokens)?;
    check_statement(&stmt)?;
    Ok(stmt)
}

/// Iteratively scans consecutive `EXPLAIN` prefixes and wraps the single inner statement.
fn parse_with_nested_explain(dialect: &GenericDialect, tokens: &[Token]) -> Res<Statement> {
    let mut explain_starts: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        while i < tokens.len() && matches!(tokens[i], Token::Whitespace(_)) {
            i += 1;
        }
        if let Some(Token::Word(w)) = tokens.get(i)
            && w.keyword == Keyword::EXPLAIN
        {
            explain_starts.push(i);
            if explain_starts.len() > MAX_EXPLAIN_DEPTH {
                return Err(format!(
                    "the query failed: EXPLAIN nests more than {MAX_EXPLAIN_DEPTH} levels deep"
                ));
            }
            i += 1;
            loop {
                while i < tokens.len() && matches!(tokens[i], Token::Whitespace(_)) {
                    i += 1;
                }
                match tokens.get(i) {
                    Some(Token::Word(w))
                        if matches!(
                            w.keyword,
                            Keyword::ANALYZE | Keyword::VERBOSE | Keyword::FORMAT | Keyword::QUERY
                        ) || w.value.eq_ignore_ascii_case("PLAN")
                            || w.value.eq_ignore_ascii_case("ESTIMATE") =>
                    {
                        let is_fmt = w.keyword == Keyword::FORMAT;
                        i += 1;
                        if is_fmt {
                            while i < tokens.len() && matches!(tokens[i], Token::Whitespace(_)) {
                                i += 1;
                            }
                            if i < tokens.len() {
                                i += 1;
                            }
                        }
                    }
                    Some(Token::LParen) => {
                        let mut depth = 1usize;
                        i += 1;
                        while i < tokens.len() && depth > 0 {
                            match tokens[i] {
                                Token::LParen => depth += 1,
                                Token::RParen => depth -= 1,
                                _ => {}
                            }
                            i += 1;
                        }
                    }
                    _ => break,
                }
            }
        } else {
            break;
        }
    }

    if explain_starts.len() < 2 {
        return parse_single(dialect, tokens.to_vec());
    }

    // Parse the innermost EXPLAIN + query once, then wrap each outer EXPLAIN iteratively.
    let last_start = *explain_starts.last().unwrap();
    let mut current = parse_single(dialect, tokens[last_start..].to_vec())?;
    let dummy_select = Tokenizer::new(dialect, "SELECT 1")
        .tokenize()
        .map_err(|e| format!("the query failed: {e}"))?;

    for pair in explain_starts.windows(2).rev() {
        let (start, end) = (pair[0], pair[1]);
        let mut outer_tokens = Vec::with_capacity((end - start) + dummy_select.len());
        outer_tokens.extend_from_slice(&tokens[start..end]);
        outer_tokens.extend_from_slice(&dummy_select);
        let outer = parse_single(dialect, outer_tokens)?;
        current = match outer {
            Statement::Explain {
                describe_alias,
                analyze,
                verbose,
                query_plan,
                estimate,
                format,
                options,
                ..
            } => Statement::Explain {
                describe_alias,
                analyze,
                verbose,
                query_plan,
                estimate,
                statement: Box::new(current),
                format,
                options,
            },
            _ => return Err(ONLY_SELECT.into()),
        };
    }
    Ok(current)
}

fn parse_single(dialect: &GenericDialect, tokens: Vec<Token>) -> Res<Statement> {
    let mut parser = Parser::new(dialect)
        .with_recursion_limit(MAX_EXPR_DEPTH + 16)
        .with_tokens(tokens);
    let mut stmts = match parser.parse_statements() {
        Ok(s) => s,
        Err(ParserError::RecursionLimitExceeded) => return Err(depth_message()),
        Err(e) => return Err(format!("the query failed: {e}")),
    };
    if stmts.is_empty() {
        return Err("the query failed: empty SQL statement".into());
    }
    if stmts.len() > 1 {
        return Err(
            "the query failed: This feature is not implemented: The context currently only supports a single SQL statement"
                .into(),
        );
    }
    Ok(stmts.pop().unwrap())
}

fn is_disallowed_leading_statement(tokens: &[&Token]) -> bool {
    let mut i = 0;
    loop {
        match tokens.get(i) {
            Some(Token::Word(w)) if w.keyword == Keyword::EXPLAIN => {
                i += 1;
                loop {
                    match tokens.get(i) {
                        Some(Token::Word(w))
                            if matches!(
                                w.keyword,
                                Keyword::ANALYZE
                                    | Keyword::VERBOSE
                                    | Keyword::FORMAT
                                    | Keyword::QUERY
                            ) || w.value.eq_ignore_ascii_case("PLAN")
                                || w.value.eq_ignore_ascii_case("ESTIMATE") =>
                        {
                            i += 1;
                            if w.keyword == Keyword::FORMAT && i < tokens.len() {
                                i += 1;
                            }
                        }
                        Some(Token::LParen) => {
                            let mut depth = 1usize;
                            i += 1;
                            while i < tokens.len() && depth > 0 {
                                match tokens[i] {
                                    Token::LParen => depth += 1,
                                    Token::RParen => depth -= 1,
                                    _ => {}
                                }
                                i += 1;
                            }
                        }
                        _ => break,
                    }
                }
            }
            _ => break,
        }
    }
    let Some(Token::Word(w)) = tokens.get(i) else {
        return false;
    };
    matches!(
        w.keyword,
        Keyword::CREATE
            | Keyword::DROP
            | Keyword::INSERT
            | Keyword::UPDATE
            | Keyword::DELETE
            | Keyword::ALTER
            | Keyword::TRUNCATE
            | Keyword::COPY
            | Keyword::SET
            | Keyword::SHOW
            | Keyword::DESCRIBE
            | Keyword::DESC
            | Keyword::VACUUM
            | Keyword::GRANT
            | Keyword::REVOKE
            | Keyword::MERGE
            | Keyword::CALL
            | Keyword::PRAGMA
            | Keyword::USE
            | Keyword::ATTACH
            | Keyword::DETACH
            | Keyword::LOAD
            | Keyword::INSTALL
            | Keyword::EXPORT
            | Keyword::IMPORT
            | Keyword::ANALYZE
            | Keyword::COMMENT
            | Keyword::PREPARE
            | Keyword::EXECUTE
            | Keyword::DEALLOCATE
            | Keyword::LOCK
            | Keyword::START
            | Keyword::BEGIN
            | Keyword::COMMIT
            | Keyword::ROLLBACK
            | Keyword::DISCARD
            | Keyword::FLUSH
    ) || w.value.eq_ignore_ascii_case("RESET")
        || w.value.eq_ignore_ascii_case("REINDEX")
        || w.value.eq_ignore_ascii_case("CLUSTER")
        || w.value.eq_ignore_ascii_case("CHECKPOINT")
}

fn check_statement(stmt: &Statement) -> Res<()> {
    match stmt {
        Statement::Query(_) => {
            check_ast(stmt)?;
            check_bounded_sizes(stmt)?;
            Ok(())
        }
        Statement::Explain {
            describe_alias: DescribeAlias::Explain,
            statement,
            ..
        } => check_statement(statement),
        _ => Err(ONLY_SELECT.into()),
    }
}

/// Validates expression depth, total AST node budget, and rejects `SELECT ... INTO`
/// and locking clauses (`FOR UPDATE`/`FOR SHARE`) at any nesting depth (CTEs, subqueries, etc.).
struct AstGuard {
    expr_depth: usize,
    nodes: usize,
}

impl Visitor for AstGuard {
    type Break = String;

    fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<String> {
        self.nodes += 1;
        if self.nodes > MAX_AST_NODES {
            return ControlFlow::Break(
                "the query failed: query is too complex; simplify it".into(),
            );
        }
        if !q.locks.is_empty() {
            return ControlFlow::Break(
                "the query failed: FOR UPDATE / FOR SHARE locking clauses are not supported".into(),
            );
        }
        if q.for_clause.is_some()
            || q.settings.is_some()
            || q.format_clause.is_some()
            || !q.pipe_operators.is_empty()
        {
            return ControlFlow::Break(
                "the query failed: unsupported query modifier clause".into(),
            );
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_select(&mut self, sel: &Select) -> ControlFlow<String> {
        if sel.into.is_some() {
            return ControlFlow::Break("the query failed: SELECT INTO is not supported".into());
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, _: &Expr) -> ControlFlow<String> {
        self.nodes += 1;
        if self.nodes > MAX_AST_NODES {
            return ControlFlow::Break(
                "the query failed: query is too complex; simplify it".into(),
            );
        }
        self.expr_depth += 1;
        if self.expr_depth > MAX_EXPR_DEPTH {
            ControlFlow::Break(depth_message())
        } else {
            ControlFlow::Continue(())
        }
    }

    fn post_visit_expr(&mut self, _: &Expr) -> ControlFlow<String> {
        self.expr_depth -= 1;
        ControlFlow::Continue(())
    }
}

fn check_ast(stmt: &Statement) -> Res<()> {
    let mut guard = AstGuard {
        expr_depth: 0,
        nodes: 0,
    };
    match stmt.visit(&mut guard) {
        ControlFlow::Break(msg) => Err(msg),
        ControlFlow::Continue(()) => Ok(()),
    }
}

/// Evaluates an expression of integer literals for pre-execution size caps.
fn const_int(e: &Expr) -> Option<i128> {
    match e {
        Expr::Value(v) => match &v.value {
            Value::Number(s, _) => s.parse::<i128>().ok(),
            _ => None,
        },
        Expr::Nested(inner) => const_int(inner),
        Expr::Cast { expr, .. } => const_int(expr),
        Expr::UnaryOp {
            op: UnaryOperator::Minus,
            expr,
        } => const_int(expr)?.checked_neg(),
        Expr::UnaryOp {
            op: UnaryOperator::Plus,
            expr,
        } => const_int(expr),
        Expr::BinaryOp { left, op, right } => {
            let (l, r) = (const_int(left)?, const_int(right)?);
            match op {
                BinaryOperator::Plus => l.checked_add(r),
                BinaryOperator::Minus => l.checked_sub(r),
                BinaryOperator::Multiply => l.checked_mul(r),
                BinaryOperator::Divide => l.checked_div(r),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Estimates the byte length of a text literal or nested `repeat`/`lpad`/`rpad` expression.
fn const_text_len(e: &Expr) -> i128 {
    match e {
        Expr::Value(v) => match &v.value {
            Value::SingleQuotedString(s)
            | Value::DoubleQuotedString(s)
            | Value::EscapedStringLiteral(s) => s.len().max(1) as i128,
            _ => 1,
        },
        Expr::Nested(inner) | Expr::Cast { expr: inner, .. } => const_text_len(inner),
        Expr::Function(f) => {
            if let FunctionArguments::List(list) = &f.args {
                let args: Vec<&Expr> = list
                    .args
                    .iter()
                    .filter_map(|a| match a {
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(x))
                        | FunctionArg::Named {
                            arg: FunctionArgExpr::Expr(x),
                            ..
                        } => Some(x),
                        _ => None,
                    })
                    .collect();
                let name = f.name.to_string().to_ascii_lowercase();
                if name == "repeat"
                    && let (Some(t), Some(n)) =
                        (args.first(), args.get(1).and_then(|x| const_int(x)))
                    && n > 0
                {
                    return n.saturating_mul(const_text_len(t));
                }
                if matches!(name.as_str(), "lpad" | "rpad")
                    && let Some(n) = args.get(1).and_then(|x| const_int(x))
                    && n > 0
                {
                    return n;
                }
            }
            1
        }
        _ => 1,
    }
}

struct SizeChecker;

impl Visitor for SizeChecker {
    type Break = String;

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<String> {
        let Expr::Function(f) = expr else {
            return ControlFlow::Continue(());
        };
        let FunctionArguments::List(arg_list) = &f.args else {
            return ControlFlow::Continue(());
        };
        let args: Vec<&Expr> = arg_list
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
            .collect();
        let name = f.name.to_string().to_ascii_lowercase();
        let arg = |i: usize| args.get(i).and_then(|e| const_int(e));
        let too_big = |n: &str, size: i128, max: i128, unit: &str| {
            ControlFlow::Break(format!(
                "the query failed: {n} would build {size} {unit}, over the {max} this tool allows; use a smaller size"
            ))
        };
        match name.as_str() {
            "repeat" => {
                if let (Some(n), Some(text)) = (arg(1), args.first()) {
                    let size = n.saturating_mul(const_text_len(text));
                    if size > MAX_TEXT_BYTES {
                        return too_big(&name, size, MAX_TEXT_BYTES, "bytes");
                    }
                }
            }
            "lpad" | "rpad" => {
                if let Some(n) = arg(1)
                    && n > MAX_TEXT_BYTES
                {
                    return too_big(&name, n, MAX_TEXT_BYTES, "characters");
                }
            }
            "array_repeat" => {
                if let Some(n) = arg(1)
                    && n > MAX_ELEMENTS
                {
                    return too_big(&name, n, MAX_ELEMENTS, "elements");
                }
            }
            "range" | "generate_series" => {
                let count = match args.len() {
                    1 => arg(0),
                    2 => arg(0).zip(arg(1)).map(|(a, b)| b.saturating_sub(a)),
                    3 => match (arg(0), arg(1), arg(2)) {
                        (Some(a), Some(b), Some(step)) if step != 0 => {
                            b.checked_sub(a).and_then(|d| d.checked_div(step))
                        }
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(n) = count
                    && n > MAX_ELEMENTS
                {
                    return too_big(&name, n, MAX_ELEMENTS, "elements");
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }
}

fn check_bounded_sizes(stmt: &Statement) -> Res<()> {
    let mut checker = SizeChecker;
    match stmt.visit(&mut checker) {
        ControlFlow::Break(msg) => Err(msg),
        ControlFlow::Continue(()) => Ok(()),
    }
}
