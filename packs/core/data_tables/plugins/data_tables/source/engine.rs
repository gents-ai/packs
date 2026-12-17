//! The SQL engine: pure-Rust synchronous pull-iterator execution over this
//! plugin's own table scans, inside a fixed operator memory pool and with no disk.
//!
//! Only read-only queries are accepted. A query that has no `ORDER BY` still
//! returns its rows in a documented, repeatable order: a plain scan (filters,
//! projections and `LIMIT` over one table) keeps the file's row order, and any
//! other shape (aggregates, joins, `DISTINCT`, windows, set operations) is
//! sorted by all its output columns, ascending, NULLs last, so a paged read of
//! it is stable.
use std::sync::Arc;

use arrow_array::{Array, ArrayRef, RecordBatch, RecordBatchOptions};
use arrow_cast::cast;
use arrow_schema::{ArrowError, DataType, Schema, SchemaRef};

use crate::Res;
use crate::catalog::Catalog;
use crate::sql::{self, Plan};
use crate::table::ScanError;

/// The longest SQL text accepted.
pub const MAX_SQL_BYTES: usize = 64 * 1024;
/// The deepest an expression may nest (a chain of 300 additions is 300 deep).
pub const MAX_EXPR_DEPTH: usize = 256;

/// How the rows of a result are ordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// The query has its own `ORDER BY`.
    Query,
    /// A plain scan: the file's row order.
    File,
    /// Sorted by every output column, ascending, NULLs last.
    Columns,
    /// No sortable output column, so no order is guaranteed.
    None,
}

/// Errors produced while planning or running a query.
#[derive(Debug)]
pub enum EngineError {
    /// A failure from an underlying table scan (including type-inference conflicts).
    Scan(ScanError),
    /// An operator exceeded the memory pool.
    ResourcesExhausted(String),
    /// A planning or binding failure.
    Plan(String),
    /// A runtime evaluation failure (overflow, divide by zero, invalid cast, ...).
    Execution(String),
    /// An Arrow kernel or schema error.
    Arrow(ArrowError),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Scan(s) => write!(f, "{s}"),
            Self::ResourcesExhausted(m) | Self::Plan(m) | Self::Execution(m) => f.write_str(m),
            Self::Arrow(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<ScanError> for EngineError {
    fn from(e: ScanError) -> Self {
        Self::Scan(e)
    }
}

impl From<ArrowError> for EngineError {
    fn from(e: ArrowError) -> Self {
        Self::Arrow(e)
    }
}

/// A query ready to run.
pub struct Prepared {
    /// The bound plan, with the ordering rule applied.
    pub(crate) plan: Plan,
    /// Which ordering rule applies.
    pub order: Order,
}

/// A synchronous stream of Arrow [`RecordBatch`]es with a known schema.
pub struct BatchIter {
    schema: SchemaRef,
    inner: Box<dyn Iterator<Item = Result<RecordBatch, EngineError>>>,
}

impl BatchIter {
    pub fn new(
        schema: SchemaRef,
        inner: Box<dyn Iterator<Item = Result<RecordBatch, EngineError>>>,
    ) -> Self {
        Self { schema, inner }
    }

    pub fn schema(&self) -> SchemaRef {
        Arc::clone(&self.schema)
    }
}

impl Iterator for BatchIter {
    type Item = Result<RecordBatch, EngineError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }
}

/// Synchronous SQL engine over a [`Catalog`].
pub struct Engine {
    catalog: Arc<Catalog>,
    pool_bytes: usize,
}

impl Engine {
    /// An engine whose queries may hold at most `pool_bytes` in their operators.
    pub fn new(catalog: Arc<Catalog>, pool_bytes: usize) -> Res<Self> {
        Ok(Self {
            catalog,
            pool_bytes,
        })
    }

    /// Plans `sql`, which must be one query, and applies the ordering rule.
    pub fn prepare(&self, sql_text: &str) -> Res<Prepared> {
        sql::prepare(&self.catalog, sql_text)
    }

    /// Starts executing a prepared query as a synchronous pull iterator.
    pub fn stream(&self, p: Prepared) -> Result<BatchIter, EngineError> {
        sql::execute(&self.catalog, p.plan, self.pool_bytes)
    }
}

/// The scan error inside `e`, if one caused it.
pub fn scan_error(e: &EngineError) -> Option<&ScanError> {
    match e {
        EngineError::Scan(s) => Some(s),
        EngineError::Arrow(ArrowError::ExternalError(b)) => b.downcast_ref::<ScanError>(),
        _ => None,
    }
}

/// One plain sentence for an engine error.
pub fn explain(e: &EngineError) -> String {
    crate::table::scrub(&explain_raw(e))
}

const NARROW: &str = "the query needs more memory than this tool may use; narrow it with WHERE or LIMIT, select fewer columns, or aggregate before joining";

fn explain_raw(e: &EngineError) -> String {
    if let Some(s) = scan_error(e) {
        return s.to_string();
    }
    if matches!(e, EngineError::ResourcesExhausted(_)) {
        return NARROW.into();
    }
    let text = e.to_string();
    if text.contains("memory allocation failed")
        || text.contains("Range too large to materialize")
        || text.contains("capacity overflow")
        || text.contains("exceeded the collection's maximum")
    {
        return NARROW.into();
    }
    if text.contains("RecursionLimitExceeded") {
        return sql::validate::depth_message();
    }
    let first = text.lines().next().unwrap_or_default();
    let first = first
        .trim_start_matches("Compute error: ")
        .trim_start_matches("Error during planning: ")
        .trim_start_matches("Execution error: ")
        .trim_start_matches("SQL error: ")
        .trim_start_matches("Arrow error: ")
        .trim_start_matches("Schema error: ")
        .trim_start_matches("External error: ");
    let lower = first.to_ascii_lowercase();
    let note = if lower.contains("divide by zero") || lower.contains("division by zero") {
        " (guard the divisor with NULLIF)"
    } else if lower.contains("overflow") || lower.contains("out of range") {
        " (cast the values to a wider type, such as DECIMAL(38,0), first)"
    } else {
        ""
    };
    format!("the query failed: {}{note}", first.trim_end_matches('.'))
}

/// The columns of `b` with view types turned into plain ones, which everything downstream reads.
pub fn plain(b: &RecordBatch) -> Result<RecordBatch, ArrowError> {
    fn fix(a: &ArrayRef) -> Result<ArrayRef, ArrowError> {
        match a.data_type() {
            DataType::Utf8View => cast(a, &DataType::Utf8),
            DataType::BinaryView => cast(a, &DataType::Binary),
            _ => Ok(Arc::clone(a)),
        }
    }
    if !b
        .schema()
        .fields()
        .iter()
        .any(|f| matches!(f.data_type(), DataType::Utf8View | DataType::BinaryView))
    {
        return Ok(b.clone());
    }
    let cols = b.columns().iter().map(fix).collect::<Result<Vec<_>, _>>()?;
    let fields: Vec<_> = b
        .schema()
        .fields()
        .iter()
        .zip(&cols)
        .map(|(f, c)| Arc::new(f.as_ref().clone().with_data_type(c.data_type().clone())))
        .collect();
    let schema = Arc::new(Schema::new(fields));
    RecordBatch::try_new_with_options(
        schema,
        cols,
        &RecordBatchOptions::new().with_row_count(Some(b.num_rows())),
    )
}

impl std::fmt::Debug for Catalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Catalog").finish_non_exhaustive()
    }
}
