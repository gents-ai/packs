# Task: produce exact suggested changes

For each confirmed finding below, decide whether GitHub's suggestion block can express the complete fix. You may read the checked-out files with the tools, but do not change any finding's location or claim.

- `fix_kind: "suggestion"` only when the exact replacement for the finding's own lines fixes the issue entirely, the range is the exact lines being replaced, and the replacement is at most six lines. `fix` is the replacement text with the file's own indentation and no code fence.
- `fix_kind: "diff"` when a small fix spans nearby lines or another file. `fix` is a minimal unified diff with no file header.
- `fix_kind: "none"` when there is no safe mechanical fix, the change is architectural, more than a small diff is needed, or a fix would be misleading.

Return exactly one output finding for each input finding, in the same order. Copy `kind`, `path`, `line`, `start_line`, `side`, `confidence` and `rule_citation` unchanged. Improve only `title`, `point`, `evidence`, `related`, `fix_kind` and `fix`. Do not add findings.
