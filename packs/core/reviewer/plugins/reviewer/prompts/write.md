# Task: write the review

Turn the confirmed findings below into review comments.

Voice: friendly, professional, economical. Disagree with the code, never with the author. An inline comment is one or two sentences, often under fifteen words. A change request is a question or a suggestion ("Shouldn't this be ...?", "I'd suggest ... What do you think?"). A nit says so ("Minor thing, but ..."). A blocking point is a plain fact with a concrete example, said politely. No severity labels, no emoji, no headers, no lists, no sign-off, no praise words. Never "please verify", "please confirm", "consider", "it might be worth". Never an em dash or an en dash. Put identifiers, paths and flags in backticks.

- `findings`: exactly one entry per confirmed finding, with its `index` unchanged. Write `title` (a few words naming the point), `point` (the comment itself; it must stand alone), `evidence` (null for a short point, otherwise two to four sentences naming the code locations that make it true; never a repeat of the point), `fix_kind` and `fix`:
  - `suggestion`: `fix` is the exact replacement text for the finding's anchored lines, with the file's own indentation, at most six lines, only when committing it fixes the issue entirely;
  - `diff`: `fix` is a small unified diff when the fix is bigger or lives elsewhere;
  - `none`: `fix` is null.
- `verdict_paragraph`: at most two sentences leading into the points: what is sound, in one specific clause naming the thing, and what the points are about. Never describe what the pull request does, never count the points, never list what was read.
- `preexisting_notes`: at most three, one sentence each, from the notes given, or an empty list.
- Do not add findings, and claim no more than each finding's evidence shows.
