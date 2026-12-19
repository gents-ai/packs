//! Render only public aggregates from the final set of comments.

use crate::markdown::{Comment, Severity};
use serde_json::Value;

pub(super) fn render(comments: &[Comment], coverage: &Value) -> String {
    let count = |level| comments.iter().filter(|c| c.severity == level).count();
    let blockers = count(Severity::Blocker);
    let issues = count(Severity::Issue);
    let nits = count(Severity::Nit);
    let files = comments
        .iter()
        .map(|c| c.path.as_str())
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let partial = coverage["complete"] != true
        || !matches!(coverage["mode"].as_str(), Some("full" | "local"))
        || ["skipped", "beyond", "limitations"]
            .iter()
            .any(|key| !coverage[key].as_array().is_some_and(Vec::is_empty));
    let priority = match (blockers, issues, nits) {
        _ if partial => "Unscored · Limited scope",
        (0, 0, 0) => "1/5 · No findings `■□□□□`",
        (0, 0, _) => "2/5 · Nits only `■■□□□`",
        (0, _, _) => "3/5 · Issues raised `■■■□□`",
        (1, _, _) => "4/5 · One blocker `■■■■□`",
        _ => "5/5 · Multiple blockers `■■■■■`",
    };
    format!(
        "### Review priority · {priority}\n\n\
         | Blockers | Issues | Nits | Files with findings |\n\
         | ---: | ---: | ---: | ---: |\n\
         | **{blockers}** | {issues} | {nits} | {files} |\n\n\
         <details><summary>How priority works</summary>\n\n\
         Only retained review comments count. The five levels are no findings, nits only, \
         issues, one blocker and multiple blockers. Priority does not indicate approval or CI status.\n\n\
         </details>"
    )
}
