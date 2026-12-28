use std::io::Read;

use anyhow::Result;
use serde_json::{Value, json};

/// Claude Code asks this before each tool. The rules of the user's own settings add up with ours
/// and often allow far more than golem, but a hook's refusal beats them all.
pub fn run() -> Result<()> {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s)?;
    let call: Value = serde_json::from_str(&s).unwrap_or_default();
    if !allowed(&call) {
        println!(
            "{}",
            json!({ "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": "Voice mode only allows single `golem` commands. \
                    Tell the user this needs the unlimited access in Golem Voice's settings.",
            }})
        );
    }
    Ok(())
}

fn allowed(call: &Value) -> bool {
    match call["tool_name"].as_str() {
        Some("Read" | "Skill" | "WebSearch" | "WebFetch") => true,
        Some("Bash") => call["tool_input"]["command"]
            .as_str()
            .is_some_and(only_golem),
        _ => false,
    }
}

/// One `golem` command that drives the hidden desktop, with nothing the shell would run besides
/// it. `golem voice` is left out: it would let the agent turn itself off or talk to itself.
fn only_golem(command: &str) -> bool {
    let command = command.trim();
    let mut words = command.split_ascii_whitespace();
    if words.next() != Some("golem")
        || !matches!(
            words.next(),
            None | Some(
                "up" | "down"
                    | "status"
                    | "run"
                    | "shot"
                    | "act"
                    | "elements"
                    | "env"
                    | "help"
                    | "--help"
            )
        )
    {
        return false;
    }
    let mut quote = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('\''), _) => {}
            (_, '`' | '$') => return false,
            (_, '\\') => {
                if chars.next().is_none_or(|c| c == '\n') {
                    return false;
                }
            }
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, ';' | '&' | '|' | '<' | '>' | '(' | ')' | '\n' | '\r') => return false,
            (None, _) => {}
        }
    }
    quote.is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lets_only_golem_through() {
        for ok in [
            "golem",
            "golem status",
            r#"golem act 'click 10 20' 'type "a; b && c | d"'"#,
            r#"golem act "wait-for \"OK\"""#,
            "golem act --no-shot 'press ctrl+l\ntype \"$x\"'",
        ] {
            assert!(only_golem(ok), "{ok}");
        }
        for bad in [
            "touch /tmp/x",
            "golemx",
            "golem voice off",
            "golem 'voice' off",
            "golem --size 1x1 voice off",
            "golem status; touch /tmp/x",
            "golem status && ls",
            "golem status | sh",
            "golem act \"$(touch /tmp/x)\"",
            "golem act `id`",
            "golem status > ~/.bashrc",
            "golem status\ntouch /tmp/x",
            "golem act 'unfinished",
            "PATH=/tmp golem status",
            "golem status \\\n; id",
        ] {
            assert!(!only_golem(bad), "{bad}");
        }
        assert!(!allowed(&json!({ "tool_name": "Edit", "tool_input": {} })));
        assert!(!allowed(&json!({})));
    }
}
