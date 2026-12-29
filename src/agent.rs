use crate::{
    model::*,
    planning,
    process::Process,
    security::{clip, redact},
    worker::Journal,
    workspace::{Config, Space, command},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    io::Write,
    sync::mpsc::RecvTimeoutError,
    time::{Duration, Instant},
};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Protocol {
    Exec,
    Rpc,
    Claude,
    OpenCode,
}

fn launch(
    config: &Config,
    offer: &Offer,
    space: &Space,
    prompt: &str,
) -> Result<(Process, Protocol)> {
    let r = &offer.request;
    let protocol = match r.provider {
        Provider::Codex if r.access == Access::Read => Protocol::Exec,
        Provider::Codex => Protocol::Rpc,
        Provider::Claude => Protocol::Claude,
        Provider::OpenCode => Protocol::OpenCode,
    };
    let mut cmd = command(config.program(r.provider));
    space.apply_env(&mut cmd);
    match protocol {
        Protocol::Exec => {
            cmd.args([
                "exec",
                "--sandbox",
                "read-only",
                "--ignore-user-config",
                "--skip-git-repo-check",
                "--json",
            ]);
            if !r.model.is_empty() {
                cmd.arg("--model").arg(&r.model);
            }
            if !offer.session.is_empty() {
                cmd.arg("resume").arg(&offer.session);
            }
            cmd.arg("-");
        }
        Protocol::Rpc => {
            cmd.args([
                "app-server",
                "--stdio",
                "-c",
                r#"approval_policy="on-request""#,
                "-c",
                r#"sandbox_mode="workspace-write""#,
            ]);
            #[cfg(windows)]
            if r.access == Access::Write {
                cmd.args(["-c", r#"windows.sandbox="unelevated""#]);
            }
        }
        Protocol::Claude => {
            cmd.args([
                "-p",
                "--verbose",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--strict-mcp-config",
                "--setting-sources",
                "user",
            ]);
            match r.access {
                Access::Read => {
                    cmd.args([
                        "--restricted",
                        "--tools",
                        "Read,Glob,Grep",
                        "--permission-mode",
                        "dontAsk",
                    ]);
                }
                Access::Write => {
                    cmd.args([
                        "--restricted",
                        "--tools",
                        "Read,Glob,Grep,Edit,Write,AskUserQuestion",
                        "--permission-mode",
                        "manual",
                        "--permission-prompt-tool",
                        "stdio",
                    ]);
                }
                Access::Full => {
                    cmd.args([
                        "--permission-mode",
                        "manual",
                        "--permission-prompt-tool",
                        "stdio",
                    ]);
                }
            }
            if !r.model.is_empty() {
                cmd.arg("--model").arg(&r.model);
            }
            if !offer.session.is_empty() {
                cmd.arg("--resume").arg(&offer.session);
            }
        }
        Protocol::OpenCode => {
            cmd.args(["run", "--pure", "--format", "json", "--agent", "plan"]);
            cmd.env(
                "OPENCODE_CONFIG_CONTENT",
                r#"{"permission":{"*":"deny","read":"allow","glob":"allow","grep":"allow"}}"#,
            );
            if !r.model.is_empty() {
                cmd.arg("--model").arg(&r.model);
            }
            if !offer.session.is_empty() {
                cmd.arg("--session").arg(&offer.session);
            }
        }
    }
    let mut process = Process::spawn(cmd)?;
    match protocol{
 Protocol::Exec|Protocol::OpenCode=>{
 let mut input=process.input.take().context("Missing stdin")?;
 input.write_all(prompt.as_bytes())?;
 input.write_all(b"\n")?;
 }
 Protocol::Rpc=>process.write(&json!({"method":"initialize","id":1,"params":{"clientInfo":{"name":"arzion","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}}))?,
 Protocol::Claude=>process.write(&json!({"type":"user","message":{"role":"user","content":prompt},"parent_tool_use_id":null,"session_id":offer.session}))?,
 }
    Ok((process, protocol))
}

enum Pending {
    CodexApproval(Value),
    CodexQuestion(Value, String),
    Claude(String, Value),
    ClaudeQuestion(String, Value, String),
}
impl Pending {
    fn answer(self, value: &str) -> Value {
        match self {
            Self::CodexApproval(id) => {
                json!({"id":id,"result":{"decision":if value=="allow"{"accept"}else{"decline"}}})
            }
            Self::CodexQuestion(id, key) => {
                json!({"id":id,"result":{"answers":{(key):{"answers":[value]}}}})
            }
            Self::Claude(id, input) => claude_reply(&id, input, value == "allow"),
            Self::ClaudeQuestion(id, mut input, key) => {
                input["answers"] = json!({(key):value});
                claude_reply(&id, input, true)
            }
        }
    }
}
fn claude_reply(id: &str, input: Value, allow: bool) -> Value {
    let result = if allow {
        json!({"behavior":"allow","updatedInput":input})
    } else {
        json!({"behavior":"deny","message":"Declined by operator"})
    };
    json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":result}})
}
fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}
fn set_session(j: &mut Journal, id: &str) {
    if !id.is_empty()
        && id.len() <= 160
        && id
            .bytes()
            .all(|v| v.is_ascii_alphanumeric() || b"-_".contains(&v))
    {
        j.status.session = id.into()
    }
}
fn output(j: &mut Journal, s: &str) {
    if !s.is_empty() {
        j.status.output = clip(&redact(s), MAX_TEXT);
    }
}
fn public_error(v: &Value) -> String {
    let s = v
        .as_str()
        .or_else(|| v["message"].as_str())
        .unwrap_or("Provider rejected request");
    clip(&redact(s), 512)
}

struct Stream<'a> {
    offer: &'a Offer,
    space: &'a Space,
    prompt: String,
    protocol: Protocol,
    pending: Option<Pending>,
    done: bool,
}
impl Stream<'_> {
    fn message(&mut self, v: Value, p: &mut Process, j: &mut Journal) -> Result<()> {
        let kind = string(&v, "type");
        ensure!(kind != "arzion_limit", "Provider event exceeded 4 MiB");
        match self.protocol {
            Protocol::Exec => match kind {
                "thread.started" => {
                    set_session(j, string(&v, "thread_id"));
                    j.log("Thread started");
                }
                "turn.started" => j.log("Turn started"),
                "item.started" => j.log(&format!("Started {}", string(&v["item"], "type"))),
                "item.completed" => {
                    let item = &v["item"];
                    let name = string(item, "type");
                    if name == "agent_message" {
                        output(j, string(item, "text"));
                    }
                    if !name.is_empty() && name != "reasoning" {
                        j.log(&format!("Completed {name}"));
                    }
                }
                "turn.completed" => self.done = true,
                "turn.failed" => bail!("{}", public_error(&v["error"])),
                "error" => j.log(&public_error(&v["message"])),
                _ => (),
            },
            Protocol::Claude => {
                set_session(j, string(&v, "session_id"));
                match kind {
                    "system" if string(&v, "subtype") == "init" => j.log("Session ready"),
                    "assistant" => {
                        if let Some(parts) = v["message"]["content"].as_array() {
                            let mut text = vec![];
                            for part in parts {
                                match string(part, "type") {
                                    "text" => text.push(string(part, "text")),
                                    "tool_use" => {
                                        j.log(&format!("Requested {}", string(part, "name")))
                                    }
                                    _ => (),
                                }
                            }
                            output(j, &text.join("\n"));
                        }
                    }
                    "control_request" => {
                        let req = &v["request"];
                        let id = string(&v, "request_id").to_owned();
                        let input = &req["input"];
                        let tool = string(req, "tool_name");
                        if self.offer.request.access == Access::Read
                            || string(req, "subtype") != "can_use_tool"
                            || self.pending.is_some()
                        {
                            p.write(&claude_reply(&id, Value::Null, false))?;
                        } else if tool == "AskUserQuestion" {
                            let question = string(&input["questions"][0], "question").to_owned();
                            j.ask(&question, false)?;
                            self.pending =
                                Some(Pending::ClaudeQuestion(id, input.clone(), question));
                        } else {
                            let detail = if let Some(path) = input["file_path"].as_str() {
                                path
                            } else {
                                string(input, "command")
                            };
                            j.ask(&format!("Allow {tool} once?\n{detail}"), true)?;
                            self.pending = Some(Pending::Claude(id, input.clone()));
                        }
                    }
                    "result" => {
                        if v["is_error"] == true || string(&v, "subtype") != "success" {
                            bail!("{}", public_error(&v["result"]))
                        }
                        output(j, string(&v, "result"));
                        self.done = true;
                    }
                    _ => (),
                }
            }
            Protocol::OpenCode => {
                set_session(j, string(&v, "sessionID"));
                match kind {
                    "text" => output(j, string(&v["part"], "text")),
                    "step_start" => j.log("Step started"),
                    "tool_use" => j.log(&format!("Used {}", string(&v["part"], "tool"))),
                    "step_finish" => self.done = true,
                    "error" => bail!("{}", public_error(&v["error"])),
                    _ => (),
                }
            }
            Protocol::Rpc => self.rpc(&v, p, j)?,
        }
        Ok(())
    }
    fn rpc(&mut self, v: &Value, p: &mut Process, j: &mut Journal) -> Result<()> {
        let r = &self.offer.request;
        let id = &v["id"];
        let method = string(v, "method");
        let params = &v["params"];
        if !v["error"].is_null() {
            bail!("{}", public_error(&v["error"]))
        }
        if method.is_empty() {
            match id.as_u64() {
                Some(1) => {
                    p.write(&json!({"method":"initialized"}))?;
                    let mut settings = json!({"cwd":self.space.record.folder,"approvalPolicy":"on-request","sandbox":if r.access==Access::Full{"danger-full-access"}else{"workspace-write"}});
                    if !r.model.is_empty() {
                        settings["model"] = json!(r.model);
                    }
                    let start = if self.offer.session.is_empty() {
                        "thread/start"
                    } else {
                        settings["threadId"] = json!(self.offer.session);
                        "thread/resume"
                    };
                    p.write(&json!({"id":2,"method":start,"params":settings}))?;
                }
                Some(2) => {
                    let result = &v["result"];
                    let effective = string(&result["sandbox"], "type");
                    ensure!(
                        effective == "workspaceWrite"
                            || (r.access == Access::Full && effective == "dangerFullAccess"),
                        "Provider did not confirm the requested sandbox"
                    );
                    ensure!(
                        result["approvalPolicy"] == "on-request",
                        "Provider approval policy mismatch"
                    );
                    let thread = string(&result["thread"], "id");
                    ensure!(!thread.is_empty(), "No thread ID");
                    set_session(j, thread);
                    j.log("Session ready");
                    p.write(&json!({"id":3,"method":"turn/start","params":{"threadId":thread,"input":[{"type":"text","text":self.prompt}]}}))?;
                }
                _ => (),
            }
            return Ok(());
        }
        match method {
            "item/agentMessage/delta" => {
                let delta = string(params, "delta");
                if j.status.output.len() + delta.len() <= MAX_TEXT {
                    j.status.output.push_str(delta);
                }
            }
            "item/completed" => {
                let item = &params["item"];
                let name = string(item, "type");
                if name == "agentMessage" {
                    output(j, string(item, "text"))
                }
                if !matches!(name, "reasoning" | "userMessage" | "") {
                    j.log(&format!("Completed {name}"));
                }
            }
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                if self.pending.is_some() {
                    p.write(&Pending::CodexApproval(id.clone()).answer("deny"))?;
                } else {
                    let detail = if method.contains("commandExecution") {
                        string(params, "command")
                    } else {
                        string(params, "grantRoot")
                    };
                    j.ask(
                        &format!(
                            "Approve {} once?\n{}\n{}",
                            if method.contains("commandExecution") {
                                "command"
                            } else {
                                "file access"
                            },
                            detail,
                            string(params, "reason")
                        ),
                        true,
                    )?;
                    self.pending = Some(Pending::CodexApproval(id.clone()));
                }
            }
            "item/tool/requestUserInput" => {
                ensure!(self.pending.is_none(), "Overlapping input requests");
                let first = &params["questions"][0];
                j.ask(string(first, "question"), false)?;
                self.pending = Some(Pending::CodexQuestion(
                    id.clone(),
                    string(first, "id").to_owned(),
                ));
            }
            "turn/completed" => {
                if string(&params["turn"], "status") != "completed" {
                    bail!("{}", public_error(&params["turn"]["error"]))
                }
                self.done = true
            }
            _ if !id.is_null() => p.write(
                &json!({"id":id,"error":{"code":-32601,"message":"Unsupported Arzion control"}}),
            )?,
            _ => (),
        }
        Ok(())
    }
}

pub fn execute(c: &Config, offer: &Offer, space: &Space, j: &mut Journal) -> Result<Phase> {
    let prompt = planning::instructions(&offer.request) + &offer.context;
    let (mut process, protocol) = launch(c, offer, space, &prompt)?;
    let mut stream = Stream {
        offer,
        space,
        prompt,
        protocol,
        done: false,
        pending: None,
    };
    j.log(&format!("Started {}", offer.request.provider.key()));
    j.phase(Phase::Running)?;
    let start = Instant::now();
    let mut last_save = Instant::now();
    let mut dirty = false;
    loop {
        let control = j.control()?;
        if control.cancel {
            process.stop()?;
            j.log("Process tree stopped");
            return Ok(Phase::Cancelled);
        }
        ensure!(
            start.elapsed().as_secs() < c.timeout_sec,
            "Execution timed out"
        );
        if control.pause && j.status.phase == Phase::Running {
            process.pause(true)?;
            j.phase(Phase::Paused)?;
        }
        if j.status.phase == Phase::Paused {
            if control.pause {
                std::thread::sleep(Duration::from_millis(150));
                continue;
            }
            process.pause(false)?;
            j.phase(Phase::Running)?;
        }
        if let Some(value) = j.answer(&control)? {
            let response = stream
                .pending
                .take()
                .context("Missing provider request")?
                .answer(&value);
            process.write(&response)?;
            j.log("Operator response delivered");
            j.save()?;
        }
        if dirty && last_save.elapsed() >= Duration::from_millis(400) {
            j.status.output = redact(&j.status.output);
            j.save()?;
            last_save = Instant::now();
            dirty = false;
        }
        match process.messages.recv_timeout(Duration::from_millis(150)) {
            Ok(v) => {
                stream.message(v, &mut process, j)?;
                dirty = true;
                if stream.done && matches!(protocol, Protocol::Rpc | Protocol::Claude) {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => (),
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let ok = process.finish()?;
    ensure!(
        stream.done && (ok || protocol == Protocol::Rpc),
        "Provider exited without a successful turn. Check its local login and CLI version."
    );
    j.status.output = redact(&j.status.output);
    j.log("Turn completed");
    Ok(Phase::Completed)
}
