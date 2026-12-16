//! Checks that a finding sits on the code it quotes, on a line of the diff,
//! and moves it to the changed line holding that code when it does not.
//! A finding no diff line holds is kept out of the inline comments.
use serde::{Deserialize, Serialize};

use crate::answers::Side;
use crate::diff::Hunk;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Verified,
    Reanchored,
    Unanchored,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchored {
    pub status: Status,
    pub line: u32,
    pub start_line: Option<u32>,
}

const MIN_PARTIAL: usize = 10;

fn norm(text: &str) -> String {
    text.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn matches(actual: &str, wanted: &str) -> bool {
    actual == wanted || (wanted.len() >= MIN_PARTIAL && !wanted.contains('\n') && actual.contains(wanted))
}

struct SideLine<'a> {
    number: u32,
    text: &'a str,
    changed: bool,
}

fn side_lines(hunk: &Hunk, side: Side) -> Vec<SideLine<'_>> {
    hunk.lines
        .iter()
        .filter_map(|l| {
            let number = match side {
                Side::Left => l.old?,
                Side::Right => l.new?,
            };
            Some(SideLine { number, text: &l.text, changed: l.kind != ' ' })
        })
        .collect()
}

pub fn anchor(hunks: &[Hunk], side: Side, line: u32, start_line: Option<u32>, anchor_text: &str) -> Anchored {
    let away = Anchored { status: Status::Unanchored, line, start_line };
    let wanted = norm(anchor_text);
    if wanted.is_empty() || hunks.is_empty() {
        return away;
    }
    let size = wanted.split('\n').count();
    let start = start_line.unwrap_or(line);
    let all: Vec<SideLine> = hunks.iter().flat_map(|h| side_lines(h, side)).collect();
    let at = |n: u32| all.iter().find(|l| l.number == n);
    let claimed: Option<Vec<&SideLine>> = (start..=line).map(at).collect();
    let claimed_ok = claimed
        .as_ref()
        .is_some_and(|lines| matches(&norm(&lines.iter().map(|l| l.text).collect::<Vec<_>>().join("\n")), &wanted));
    let claimed_changed = claimed_ok && claimed.as_ref().is_some_and(|lines| lines.iter().any(|l| l.changed));

    let mut best: Option<(bool, usize, u32, u32, u32)> = None;
    let home = hunks.iter().position(|h| side_lines(h, side).iter().any(|l| l.number == line));
    for (index, hunk) in hunks.iter().enumerate() {
        let rank = usize::from(Some(index) != home);
        let lines = side_lines(hunk, side);
        if lines.len() < size {
            continue;
        }
        for window in lines.windows(size) {
            if !matches(&norm(&window.iter().map(|l| l.text).collect::<Vec<_>>().join("\n")), &wanted) {
                continue;
            }
            let changed = window.iter().any(|l| l.changed);
            let last = window[window.len() - 1].number;
            let first = window[0].number;
            let distance = last.abs_diff(line);
            let better = match best {
                None => true,
                Some((bc, br, bd, _, _)) => (changed, std::cmp::Reverse(rank), std::cmp::Reverse(distance)) > (bc, std::cmp::Reverse(br), std::cmp::Reverse(bd)),
            };
            if better {
                best = Some((changed, rank, distance, first, last));
            }
        }
    }
    if claimed_ok && (claimed_changed || !best.is_some_and(|b| b.0)) {
        return Anchored { status: Status::Verified, line, start_line };
    }
    if let Some((changed, _, _, first, last)) = best {
        if !claimed_ok || changed {
            return Anchored { status: Status::Reanchored, line: last, start_line: (first != last).then_some(first) };
        }
    }
    away
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::parse_patch;

    fn hunks() -> Vec<Hunk> {
        parse_patch("@@ -1,4 +1,5 @@\n fn main() {\n-    let x = 1;\n+    let x = compute();\n+    let y = x + 1;\n     run(x);\n }")
    }

    #[test]
    fn a_true_anchor_is_kept() {
        let a = anchor(&hunks(), Side::Right, 2, None, "let x = compute();");
        assert_eq!(a, Anchored { status: Status::Verified, line: 2, start_line: None });
    }

    #[test]
    fn a_wrong_line_moves_to_the_quoted_changed_line() {
        let a = anchor(&hunks(), Side::Right, 4, None, "    let y = x + 1;");
        assert_eq!(a, Anchored { status: Status::Reanchored, line: 3, start_line: None });
        let b = anchor(&hunks(), Side::Right, 1, None, "let y = x + 1;");
        assert_eq!(b, Anchored { status: Status::Reanchored, line: 3, start_line: None });
    }

    #[test]
    fn quoted_code_outside_the_diff_is_unanchored() {
        let a = anchor(&hunks(), Side::Right, 2, None, "delete_everything();");
        assert_eq!(a.status, Status::Unanchored);
        let left = anchor(&hunks(), Side::Left, 2, None, "let x = 1;");
        assert_eq!(left.status, Status::Verified);
    }
}
