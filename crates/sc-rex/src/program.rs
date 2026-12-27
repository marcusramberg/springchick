//! What the program in a terminal says of itself, by the Program Status
//! Protocol (OSC 7501).

use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Program {
    pub app: String,
    /// At something it has not finished. That goes when the program does;
    /// anything else it said can outlive it.
    pub working: bool,
    /// When it said so, as the server writes it.
    pub at: String,
    /// The process that said so, on the server's machine.
    pub pid: Option<u32>,
}

impl Program {
    /// From a `program_status` answer; the record with no id is the
    /// program's own, the others its parts'.
    pub fn in_status(status: &Value) -> Option<Program> {
        let mut records = status["records"].as_array()?.iter();
        let own = records.find(|r| r["id"].as_str().is_none_or(str::is_empty))?;
        Program::of(own)
    }

    pub fn of(record: &Value) -> Option<Program> {
        let text = |key: &str| record[key].as_str().filter(|text| !text.is_empty());
        Some(Program {
            app: text("app").or_else(|| text("effective_app"))?.to_owned(),
            working: matches!(text("state"), Some("working" | "blocked")),
            at: text("updated_at").unwrap_or_default().to_owned(),
            pid: record["owner"]["pid"]
                .as_u64()
                .and_then(|pid| pid.try_into().ok()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_terminal_s_program_is_the_record_with_no_id() {
        // As a 1.1.0 server answers, cut down.
        let status = json!({"records": [
            {"id": "task-1", "state": "working", "effective_app": "claude-code"},
            {"state": "working", "app": "claude-code", "updated_at": "2026-12-27T12:41:40+01:00",
                "owner": {"pid": 713905, "name": "2.1.358"}},
        ]});
        let program = Program::in_status(&status).unwrap();
        assert_eq!(
            (program.app.as_str(), program.working),
            ("claude-code", true)
        );
        assert_eq!(program.at, "2026-12-27T12:41:40+01:00");
        assert_eq!(program.pid, Some(713905));
        assert_eq!(Program::in_status(&json!({"records": []})), None);
        assert_eq!(Program::in_status(&json!({})), None);
    }

    #[test]
    fn a_program_that_does_not_say_what_it_is_goes_by_what_the_server_makes_of_it() {
        let guessed = Program::of(&json!({"state": "idle", "effective_app": "codex"})).unwrap();
        assert_eq!((guessed.app.as_str(), guessed.working), ("codex", false));
        assert_eq!(guessed.pid, None);
        assert_eq!(Program::of(&json!({"state": "idle", "app": ""})), None);
    }

    #[test]
    fn a_program_that_waits_for_an_answer_is_not_finished() {
        let working = |state: &str| {
            let said = json!({"state": state, "app": "claude-code"});
            Program::of(&said).unwrap().working
        };
        assert!(working("working") && working("blocked"));
        assert!(!working("idle") && !working("done") && !working("error"));
    }
}
