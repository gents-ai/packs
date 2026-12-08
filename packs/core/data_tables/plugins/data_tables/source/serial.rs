//! Plans that run on one thread with no async runtime.
//!
//! DataFusion merges the partitions of a plan (the inputs of a `UNION ALL`, say) by spawning
//! one task per partition, which needs an async runtime; the plugin has none (see
//! `crate::block_on`), and a spawn without one is a panic. Every operator that spawns is
//! replaced here, after planning, by one that reads its partitions in turn, so that nothing
//! in a plan this module returns ever spawns.
use std::sync::Arc;

use arrow::array::{RecordBatch, StringArray};
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{DataFusionError, Result};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_expr::PhysicalExpr;
use datafusion::physical_plan::analyze::AnalyzeExec;
use datafusion::physical_plan::buffer::BufferExec;
use datafusion::physical_plan::coalesce_partitions::CoalescePartitionsExec;
use datafusion::physical_plan::display::DisplayableExecutionPlan;
use datafusion::physical_plan::limit::GlobalLimitExec;
use datafusion::physical_plan::repartition::RepartitionExec;
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, ExecutionPlanProperties, Partitioning,
    PlanProperties,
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
    match plan.downcast_ref::<AnalyzeExec>() {
        Some(analyze) => explain_analyze(analyze, context),
        None => serial(plan)?.execute(0, context),
    }
}

/// `EXPLAIN ANALYZE`, which is always the root of its plan: runs the input, drops its rows and
/// returns the plan with what each operator measured, as DataFusion's own operator does with a
/// task per input partition.
fn explain_analyze(
    analyze: &AnalyzeExec,
    context: Arc<TaskContext>,
) -> Result<SendableRecordBatchStream> {
    let input = serial(Arc::clone(analyze.input()))?;
    let schema = analyze.schema();
    let (verbose, statistics) = (analyze.verbose(), analyze.show_statistics());
    let start = std::time::Instant::now();
    let mut rows = input.execute(0, context)?;
    let out = Arc::clone(&schema);
    let output = async move {
        let mut total = 0;
        while let Some(batch) = rows.next().await.transpose()? {
            total += batch.num_rows();
        }
        drop(rows);
        let mut kinds = vec!["Plan with Metrics".to_string()];
        let mut texts = vec![
            DisplayableExecutionPlan::with_metrics(input.as_ref())
                .set_show_statistics(statistics)
                .indent(verbose)
                .to_string(),
        ];
        if verbose {
            kinds.push("Plan with Full Metrics".into());
            texts.push(
                DisplayableExecutionPlan::with_full_metrics(input.as_ref())
                    .set_show_statistics(statistics)
                    .indent(verbose)
                    .to_string(),
            );
            kinds.push("Output Rows".into());
            texts.push(total.to_string());
            kinds.push("Duration".into());
            texts.push(format!("{:?}", start.elapsed()));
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
        schema,
        futures::stream::once(output),
    )))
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
