//! Help mode: a call with `help` names a topic and gets its text back instead
//! of running, so the tool description stays a small core.
use crate::Res;

/// Each topic: its name, what it covers, and its text.
pub const TOPICS: &[(&str, &str, &str)] = &[
    (
        "filing",
        "filing a notice, the key that keeps one notice per subject, and what is refused",
        include_str!("../help/filing.md"),
    ),
    (
        "reading",
        "listing and reading notices, and who can read them",
        include_str!("../help/reading.md"),
    ),
    (
        "lifecycle",
        "open, acknowledged, dismissed and expired, and changing a notice",
        include_str!("../help/lifecycle.md"),
    ),
];

/// The text of `topic`, or of the topic list for `topics`.
pub fn text(topic: &str) -> Res<String> {
    if topic == "topics" {
        let mut out = String::from("Call with {\"help\": \"<topic>\"} for one of these topics:\n");
        for (name, about, _) in TOPICS {
            out.push_str(&format!("- {name}: {about}\n"));
        }
        return Ok(out);
    }
    TOPICS
        .iter()
        .find(|(name, _, _)| *name == topic)
        .map(|(_, _, text)| (*text).to_owned())
        .ok_or_else(|| {
            let names: Vec<&str> = TOPICS.iter().map(|(name, _, _)| *name).collect();
            format!("unknown help topic {topic}; topics: {}", names.join(", "))
        })
}
