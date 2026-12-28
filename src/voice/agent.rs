use std::process::Stdio;

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

use crate::host;
use crate::voice::config::{Access, Config};
use crate::voice::install;

#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    /// A new message begins; what came before was about an earlier step.
    Message,
    Text(String),
    Tool(String),
    Done(Option<String>),
    Gone(String),
}

/// One Claude Code process kept open for the whole conversation, so only the first question
/// pays for its start.
pub struct Agent {
    stdin: ChildStdin,
    _child: Child,
    requests: u32,
}

const PROMPT: &str = "The user is talking to you: their messages come from speech recognition, and \
your answers are read aloud and shown in a small overlay. Answer in the language they speak, in one \
to three short sentences, without Markdown, lists, code or URLs. Before using a tool, say in a few \
words what you are about to do. If a sentence makes no sense, the recognition probably failed: say \
what you understood and ask. Before anything that sends, publishes, deletes, buys or signs in, say \
exactly what you are about to do and wait for the user to say yes.";

const GOLEM: &str = " For graphical apps, use the `golem` command: it drives a hidden desktop the \
user cannot see, so tell them what is there instead of pointing at it. Run `golem --help` if no \
golem skill is listed. Run one golem command per Bash call, without cd, pipes or &&.";

impl Agent {
    pub fn spawn(config: &Config, on_event: impl Fn(AgentEvent) + Send + 'static) -> Result<Self> {
        // A user service does not always get the login shell's PATH.
        let script = r#"PATH="$1:$HOME/.local/bin:$PATH"; shift; exec claude "$@""#;
        let own = install::wrapper_dir();
        let mut sh = host::program("sh").dir(config.directory());
        if config.access == Access::Golem {
            sh = sh.env("GOLEM_NO_LIVE", "1");
        }
        let mut cmd = Command::from(sh.args(["-c", script, "sh", &own.to_string_lossy()]));
        cmd.args(["-p", "--verbose", "--include-partial-messages"])
            .args(["--input-format", "stream-json"])
            .args(["--output-format", "stream-json"])
            // The connectors' tool lists would slow every question down.
            .arg("--strict-mcp-config");
        if !config.model.is_empty() {
            cmd.args(["--model", &config.model]);
        }
        let mut prompt = PROMPT.to_string();
        match config.access {
            Access::Chat => {
                cmd.args(["--tools", ""]);
            }
            Access::Golem => {
                prompt.push_str(GOLEM);
                let golem = host::golem()
                    .iter()
                    .map(|a| crate::shell_quote(a))
                    .collect::<Vec<_>>()
                    .join(" ");
                let guard = json!({ "hooks": { "PreToolUse": [{
                    "matcher": "*",
                    "hooks": [{ "type": "command", "command": format!("{golem} voice guard || exit 2") }],
                }]}});
                cmd.args(["--settings", &guard.to_string()]);
                cmd.args(["--permission-mode", "default"])
                    .args(["--tools", "Bash,Read,Skill,WebSearch,WebFetch"])
                    .args([
                        "--allowedTools",
                        "Bash(golem *),Read,Skill,WebSearch,WebFetch",
                    ]);
            }
            Access::Full => {
                prompt.push_str(GOLEM);
                cmd.args(["--permission-mode", "bypassPermissions"]);
            }
        }
        let mut child = cmd
            .args(["--append-system-prompt", &prompt])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("could not start `claude`")?;
        let stdin = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut stderr = child.stderr.take().unwrap();
        let errors = tokio::spawn(async move {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s).await;
            s
        });
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(e) = serde_json::from_str(&line).ok().and_then(|v| parse(&v)) {
                    on_event(e);
                }
            }
            let errors = errors.await.unwrap_or_default();
            on_event(AgentEvent::Gone(
                errors.trim().lines().last().unwrap_or_default().to_string(),
            ));
        });
        Ok(Agent {
            stdin,
            _child: child,
            requests: 0,
        })
    }

    async fn send(&mut self, v: Value) -> Result<()> {
        self.stdin.write_all(format!("{v}\n").as_bytes()).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    pub async fn ask(&mut self, text: &str) -> Result<()> {
        self.send(json!({ "type": "user", "message": { "role": "user", "content": text } }))
            .await
    }

    pub async fn interrupt(&mut self) -> Result<()> {
        self.requests += 1;
        self.send(json!({
            "type": "control_request",
            "request_id": format!("golem-voice-{}", self.requests),
            "request": { "subtype": "interrupt" },
        }))
        .await
    }
}

fn parse(v: &Value) -> Option<AgentEvent> {
    if v["parent_tool_use_id"].is_string() {
        return None;
    }
    match v["type"].as_str()? {
        "stream_event" => match v["event"]["type"].as_str()? {
            "message_start" => Some(AgentEvent::Message),
            "content_block_delta" => {
                let text = v["event"]["delta"]["text"].as_str()?;
                Some(AgentEvent::Text(text.to_string()))
            }
            _ => None,
        },
        "assistant" => v["message"]["content"]
            .as_array()?
            .iter()
            .find(|b| b["type"] == "tool_use")
            .map(|b| AgentEvent::Tool(tool_label(b))),
        "result" => Some(AgentEvent::Done((v["is_error"] == true).then(|| {
            v["result"]
                .as_str()
                .or_else(|| v["errors"][0].as_str())
                .or_else(|| v["subtype"].as_str())
                .unwrap_or("error")
                .to_string()
        }))),
        _ => None,
    }
}

fn tool_label(b: &Value) -> String {
    let input = &b["input"];
    let detail = [
        "description",
        "command",
        "query",
        "url",
        "file_path",
        "skill",
    ]
    .iter()
    .find_map(|k| input[*k].as_str())
    .unwrap_or_default();
    let name = b["name"].as_str().unwrap_or_default();
    if detail.is_empty() {
        name.to_string()
    } else {
        detail
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(90)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_stream() {
        let p = |s: &str| parse(&serde_json::from_str(s).unwrap());
        assert_eq!(
            p(
                r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Bon"}},"parent_tool_use_id":null}"#
            ),
            Some(AgentEvent::Text("Bon".into()))
        );
        assert_eq!(
            p(
                r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"x"}}}"#
            ),
            None
        );
        assert_eq!(
            p(
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"golem up\nx"}}]}}"#
            ),
            Some(AgentEvent::Tool("golem up".into()))
        );
        assert_eq!(
            p(
                r#"{"type":"assistant","parent_tool_use_id":"t1","message":{"content":[{"type":"tool_use","name":"Bash","input":{}}]}}"#
            ),
            None
        );
        assert_eq!(
            p(r#"{"type":"result","is_error":false,"result":"ok"}"#),
            Some(AgentEvent::Done(None))
        );
        assert_eq!(
            p(r#"{"type":"result","is_error":true,"result":"no credit"}"#),
            Some(AgentEvent::Done(Some("no credit".into())))
        );
    }
}
