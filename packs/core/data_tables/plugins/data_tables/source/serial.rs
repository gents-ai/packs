//! Plans that run on one thread with no async runtime.
//!
//! DataFusion merges the partitions of a plan (the inputs of a `UNION ALL`, say) by spawning
//! one task per partition, which needs an async runtime; the plugin has none (see
//! `crate::block_on`), and a spawn without one is a panic. Every operator that spawns is
//! replaced here, after planning, by one that reads its partitions in turn, so that nothing
//! in a plan this module returns ever spawns.
use std::sync::Arc;

use arrow::array::{RecordBatch, StringArray};
use arrow::datatypes::SchemaRef;
use datafusion::common::format::ExplainFormat;
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{DataFusionError, Result};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_expr::{EquivalenceProperties, PhysicalExpr};
use datafusion::physical_plan::analyze::AnalyzeExec;
use datafusion::physical_plan::buffer::BufferExec;
use datafusion::physical_plan::coalesce_partitions::CoalescePartitionsExec;
use datafusion::physical_plan::display::DisplayableExecutionPlan;
use datafusion::physical_plan::limit::GlobalLimitExec;
use datafusion::physical_plan::metrics::MetricCategory;
use datafusion::physical_plan::repartition::RepartitionExec;
use datafusion::physical_plan::scalar_subquery::ScalarSubqueryExec;
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    ChildrenPropertiesMode, DisplayAs, DisplayFormatType, ExecutionPlan,
    ExecutionPlanProperties, Partitioning, PlanProperties, ReplaceChildrenOptions,
};
use futures::StreamExt;

fn partitions(plan: &Arc<dyn ExecutionPlan>) -> usize {
    plan.output_partitioning().partition_count()
}

/// `plan` as one partition.
fn one(plan: Arc<dyn ExecutionPlan>) -> Arc<dyn ExecutionPlan> {
    if partitions(&plan) > 1 {
        Arc::new(Chain::new(plan))
    } else {
        plan
    }
}

/// `plan` with every operator that would spawn a task replaced, and one output partition.
fn serial(plan: Arc<dyn ExecutionPlan>) -> Result<Arc<dyn ExecutionPlan>> {
    let plan = plan
        .transform_up(|node| {
            if let Some(merge) = node.downcast_ref::<CoalescePartitionsExec>() {
                if partitions(merge.input()) <= 1 {
                    // With one input it passes its input through and spawns nothing.
                    return Ok(Transformed::no(node));
                }
                let chain = one(Arc::clone(merge.input()));
                return Ok(Transformed::yes(match merge.fetch() {
                    Some(fetch) => Arc::new(GlobalLimitExec::new(chain, 0, Some(fetch))),
                    None => chain,
                }));
            }
            if let Some(repartition) = node.downcast_ref::<RepartitionExec>() {
                // The engine plans one partition, and into one partition every way of
                // repartitioning is the inputs one after another.
                if partitions(&node) > 1 {
                    return Err(DataFusionError::Plan(
                        "the plan splits its rows into several partitions, which this tool does not run".into(),
                    ));
                }
                return Ok(Transformed::yes(one(Arc::clone(repartition.input()))));
            }
            if let Some(analyze) = node.downcast_ref::<AnalyzeExec>() {
                // Runs its input in a task per partition, at the root of a plan or (an
                // EXPLAIN ANALYZE of an EXPLAIN ANALYZE) below it.
                let input = one(Arc::clone(analyze.input()));
                return Ok(Transformed::yes(Arc::new(Analyze::of(analyze, input)?)));
            }
            if let Some(scalar) = node.downcast_ref::<ScalarSubqueryExec>() {
                // Reads each subquery through `execute_stream`, which merges the partitions
                // of a plan that has several (a `UNION ALL`) in tasks. Its first input is
                // the query itself, which keeps its partitions.
                if scalar.subqueries().iter().all(|sub| partitions(&sub.plan) <= 1) {
                    return Ok(Transformed::no(node));
                }
                let mut inputs = vec![Arc::clone(scalar.input())];
                inputs.extend(scalar.subqueries().iter().map(|sub| one(Arc::clone(&sub.plan))));
                return Ok(Transformed::yes(node.replace_children(
                    inputs,
                    ReplaceChildrenOptions::new(ChildrenPropertiesMode::Recompute),
                )?));
            }
            if let Some(buffer) = node.downcast_ref::<BufferExec>() {
                // Reads ahead in a task of its own; without it the rows are the same.
                return Ok(Transformed::yes(Arc::clone(buffer.input())));
            }
            Ok(Transformed::no(node))
        })?
        .data;
    Ok(one(plan))
}

/// Starts `plan` as one stream that spawns nothing.
pub fn execute(
    plan: Arc<dyn ExecutionPlan>,
    context: Arc<TaskContext>,
) -> Result<SendableRecordBatchStream> {
    serial(plan)?.execute(0, context)
}

/// `EXPLAIN ANALYZE` wherever it stands in a plan: runs its input, drops the rows and returns
/// the plan with what each operator measured, as DataFusion's own operator does with a task
/// per input partition. The input is one partition.
#[derive(Debug)]
struct Analyze {
    input: Arc<dyn ExecutionPlan>,
    schema: SchemaRef,
    verbose: bool,
    statistics: bool,
    categories: Option<Vec<MetricCategory>>,
    /// The plan as PostgreSQL's JSON rather than indented text.
    json: bool,
    properties: Arc<PlanProperties>,
}

impl Analyze {
    /// What `analyze` asks for, over `input`. DataFusion's operator writes two of the four
    /// EXPLAIN formats; the others are refused here, at planning, as it refuses them when run.
    fn of(analyze: &AnalyzeExec, input: Arc<dyn ExecutionPlan>) -> Result<Self> {
        let json = match analyze.format() {
            ExplainFormat::Indent => false,
            ExplainFormat::PostgresJSON => true,
            format => {
                return Err(DataFusionError::Plan(format!(
                    "EXPLAIN ANALYZE does not write the {format} format; use FORMAT indent or FORMAT pgjson, or EXPLAIN without ANALYZE"
                )));
            }
        };
        Ok(Self::new(
            input,
            analyze.schema(),
            analyze.verbose(),
            analyze.show_statistics(),
            analyze.metric_categories().map(<[MetricCategory]>::to_vec),
            json,
        ))
    }

    fn new(
        input: Arc<dyn ExecutionPlan>,
        schema: SchemaRef,
        verbose: bool,
        statistics: bool,
        categories: Option<Vec<MetricCategory>>,
        json: bool,
    ) -> Self {
        let properties = Arc::new(PlanProperties::new(
            EquivalenceProperties::new(Arc::clone(&schema)),
            Partitioning::UnknownPartitioning(1),
            input.pipeline_behavior(),
            input.boundedness(),
        ));
        Self {
            input,
            schema,
            verbose,
            statistics,
            categories,
            json,
            properties,
        }
    }
}

fn with_categories<'a>(
    plan: DisplayableExecutionPlan<'a>,
    categories: &Option<Vec<MetricCategory>>,
) -> DisplayableExecutionPlan<'a> {
    plan.set_metric_categories(categories.clone())
}

impl DisplayAs for Analyze {
    fn fmt_as(&self, _: DisplayFormatType, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "AnalyzeExec verbose={}", self.verbose)
    }
}

impl ExecutionPlan for Analyze {
    fn name(&self) -> &str {
        "AnalyzeExec"
    }

    fn properties(&self) -> &Arc<PlanProperties> {
        &self.properties
    }

    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        vec![&self.input]
    }

    fn apply_expressions(
        &self,
        _: &mut dyn FnMut(&Arc<dyn PhysicalExpr>) -> Result<TreeNodeRecursion>,
    ) -> Result<TreeNodeRecursion> {
        Ok(TreeNodeRecursion::Continue)
    }

    fn with_new_children(
        self: Arc<Self>,
        mut children: Vec<Arc<dyn ExecutionPlan>>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        match (children.pop(), children.is_empty()) {
            (Some(input), true) => Ok(Arc::new(Self::new(
                one(input),
                Arc::clone(&self.schema),
                self.verbose,
                self.statistics,
                self.categories.clone(),
                self.json,
            ))),
            _ => Err(DataFusionError::Internal(
                "AnalyzeExec has one input".into(),
            )),
        }
    }

    fn execute(
        &self,
        partition: usize,
        context: Arc<TaskContext>,
    ) -> Result<SendableRecordBatchStream> {
        if partition != 0 {
            return Err(DataFusionError::Internal(
                "AnalyzeExec has one partition".into(),
            ));
        }
        let input = Arc::clone(&self.input);
        let out = Arc::clone(&self.schema);
        let (verbose, statistics, json) = (self.verbose, self.statistics, self.json);
        let categories = self.categories.clone();
        let start = std::time::Instant::now();
        let mut rows = input.execute(0, context)?;
        let output = async move {
            let mut total = 0;
            while let Some(batch) = rows.next().await.transpose()? {
                total += batch.num_rows();
            }
            drop(rows);
            let duration = start.elapsed();
            let shown = |plan| with_categories(plan, &categories);
            let mut kinds = vec!["Plan with Metrics".to_string()];
            let mut texts = Vec::new();
            if json {
                // As DataFusion: this format carries no statistics, and its verbose form is
                // the full metrics with the summary inside the document.
                let plan = if verbose {
                    shown(DisplayableExecutionPlan::with_full_metrics(input.as_ref()))
                        .set_summary(Some(total), Some(duration))
                } else {
                    shown(DisplayableExecutionPlan::with_metrics(input.as_ref()))
                };
                texts.push(plan.pgjson(verbose).to_string());
            } else {
                texts.push(
                    shown(DisplayableExecutionPlan::with_metrics(input.as_ref()))
                        .set_show_statistics(statistics)
                        .indent(verbose)
                        .to_string(),
                );
                if verbose {
                    kinds.push("Plan with Full Metrics".into());
                    texts.push(
                        shown(DisplayableExecutionPlan::with_full_metrics(input.as_ref()))
                            .set_show_statistics(statistics)
                            .indent(verbose)
                            .to_string(),
                    );
                    kinds.push("Output Rows".into());
                    texts.push(total.to_string());
                    kinds.push("Duration".into());
                    texts.push(format!("{duration:?}"));
                }
            }
            RecordBatch::try_new(
                out,
                vec![
                    Arc::new(StringArray::from(kinds)),
                    Arc::new(StringArray::from(texts)),
                ],
            )
            .map_err(DataFusionError::from)
        };
        Ok(Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&self.schema),
            futures::stream::once(output),
        )))
    }
}

/// The partitions of its input, one after another, as one partition. A partition is started
/// only when the one before it has ended.
#[derive(Debug)]
struct Chain {
    input: Arc<dyn ExecutionPlan>,
    properties: Arc<PlanProperties>,
}

impl Chain {
    fn new(input: Arc<dyn ExecutionPlan>) -> Self {
        // As when partitions are merged in any other way, no order of the input survives.
        let mut equivalence = input.equivalence_properties().clone();
        equivalence.clear_orderings();
        equivalence.clear_per_partition_constants();
        let properties = Arc::new(PlanProperties::new(
            equivalence,
            Partitioning::UnknownPartitioning(1),
            input.pipeline_behavior(),
            input.boundedness(),
        ));
        Self { input, properties }
    }
}

impl DisplayAs for Chain {
    fn fmt_as(&self, _: DisplayFormatType, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "ChainExec")
    }
}

impl ExecutionPlan for Chain {
    fn name(&self) -> &str {
        "ChainExec"
    }

    fn properties(&self) -> &Arc<PlanProperties> {
        &self.properties
    }

    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        vec![&self.input]
    }

    fn apply_expressions(
        &self,
        _: &mut dyn FnMut(&Arc<dyn PhysicalExpr>) -> Result<TreeNodeRecursion>,
    ) -> Result<TreeNodeRecursion> {
        Ok(TreeNodeRecursion::Continue)
    }

    fn with_new_children(
        self: Arc<Self>,
        mut children: Vec<Arc<dyn ExecutionPlan>>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        match (children.pop(), children.is_empty()) {
            (Some(input), true) => Ok(Arc::new(Self::new(input))),
            _ => Err(DataFusionError::Internal("ChainExec has one input".into())),
        }
    }

    fn execute(
        &self,
        partition: usize,
        context: Arc<TaskContext>,
    ) -> Result<SendableRecordBatchStream> {
        if partition != 0 {
            return Err(DataFusionError::Internal(
                "ChainExec has one partition".into(),
            ));
        }
        let input = Arc::clone(&self.input);
        let schema = self.schema();
        let stream = futures::stream::iter(0..partitions(&input)).flat_map(move |part| match input
            .execute(part, Arc::clone(&context))
        {
            Ok(stream) => stream,
            Err(e) => Box::pin(RecordBatchStreamAdapter::new(
                input.schema(),
                futures::stream::once(async move { Err(e) }),
            )),
        });
        Ok(Box::pin(RecordBatchStreamAdapter::new(schema, stream)))
    }
}
