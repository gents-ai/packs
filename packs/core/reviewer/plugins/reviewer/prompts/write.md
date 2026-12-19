# Task: write the review

Turn the verified findings in the JSON below into the review, in the voice and with the parts described above.

- `findings`: exactly one entry per item of `confirmed_findings`, in the same order. Copy `kind`, `path`, `line`, `start_line`, `side`, `confidence` and `rule_citation` unchanged. Write `title` (a few words: it names the comment in the short list in the review body, and names a blocker in the one sentence about blockers) and the parts `point`, `evidence`, `related`, `fix_kind`, `fix`. Do not add findings that are not in `confirmed_findings`.
- Each item of `confirmed_findings` carries the verifier's `evidence`. Set the output field `evidence` to null. The program inserts the verifier's evidence directly. Do not claim to have executed code or tests. Give the author the context needed to judge the point: which code does what, and what follows.
- A `house_rule` point names its rule file and section once, in passing.
- When one finding covers several places, name the others in `related`.
- `verdict_paragraph`: the lead-in, see the voice notes. `examined` lists what was read in substance, with an impression of what is sound; draw the one specific good thing from there if there is one. Never list what was read.
- `preexisting_notes`: at most three, one sentence each, or an empty list.
- If `nothing_to_raise` is true, `findings` is empty and `verdict_paragraph` is one or two honest sentences that name what was actually examined in substance and say there is nothing to raise, for example "Followed the new refusal path through `document_acp.rs` and its callers; nothing to raise." Name real code from `examined`, never an inventory, never what the PR does. No alert, no diagram.
