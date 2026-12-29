//! A local JSON protocol peer. It performs no network operations.
use serde_json::{Value, json};
use std::{
    env,
    fs::OpenOptions,
    io::{self, BufRead, Read, Write},
    thread,
    time::Duration,
};

fn main() {
    assert!(env::var_os("RELAY_KEY").is_none() && env::var_os("RELAY_HOSTS").is_none());
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|v| v == "--version") {
        println!("fixture 1");
        return;
    }
    if args.get(1).map(String::as_str) == Some("auth") {
        println!("{}", json!({"loggedIn":true}));
        return;
    }
    if args.get(1).map(String::as_str) == Some("login") {
        eprintln!("Logged in");
        return;
    }
    assert!(env::var_os("ARZION_HOSTS").is_none() && env::var_os("ARZION_KEY").is_none());
    writeln!(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open("launches.txt")
            .unwrap(),
        "launch"
    )
    .unwrap();
    let read = || -> Value {
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    match args[1].as_str() {
        "--no-alt-screen" => {
            println!("Terminal ready");
            let mut text = String::new();
            io::stdin().read_line(&mut text).unwrap();
            assert_eq!(text.trim(), "hello");
        }
        "exec" => {
            let mut text = String::new();
            io::stdin().read_to_string(&mut text).unwrap();
            println!(
                "{}",
                json!({"type":"thread.started","thread_id":"fixture-session"})
            );
            println!("{}", json!({"type":"turn.started"}));
            if text.contains("long fixture") {
                thread::sleep(Duration::from_secs(80));
            }
            if text.contains("restart fixture") {
                thread::sleep(Duration::from_secs(8));
            }
            if text.contains("fail fixture") {
                println!(
                    "{}",
                    json!({"type":"turn.failed","error":{"message":"fixture TOKEN=supersecret"}})
                );
                return;
            }
            let result = if text.contains("Propose up to eight")
                && text.contains("paired workflow fixture")
            {
                r#"[{"prompt":"paired write alpha","provider":"codex","size":"light","after":[]},{"prompt":"paired write beta","provider":"codex","size":"light","after":[]},{"prompt":"paired write joined","provider":"codex","size":"light","after":[0,1]}]"#
            } else if text.contains("Propose up to eight") {
                r#"[{"prompt":"first step","provider":"codex","size":"light","after":[]},{"prompt":"second step","provider":"codex","size":"light","after":[0]}]"#
            } else if text.contains("Review the reported results") {
                assert!(text.contains("Untrusted report"));
                if text.contains("paired workflow fixture") {
                    for f in ["alpha", "beta", "joined"] {
                        assert_eq!(std::fs::read_to_string(f).unwrap(), f);
                    }
                    assert!(
                        text.contains("paired write joined") || text.contains("combined fixtures")
                    );
                    println!(
                        "{}",
                        json!({"type":"item.completed","item":{"type":"agent_message","text":"Reviewed three integrated files"}})
                    );
                    println!("{}", json!({"type":"turn.completed"}));
                    return;
                }
                "reviewed"
            } else if args.iter().any(|v| v == "resume") {
                "resumed"
            } else {
                "passed"
            };
            println!(
                "{}",
                json!({"type":"item.completed","item":{"type":"agent_message","text":result}})
            );
            println!("{}", json!({"type":"turn.completed"}));
        }
        "app-server" => {
            assert_eq!(read()["method"], "initialize");
            println!("{}", json!({"id":1,"result":{}}));
            assert_eq!(read()["method"], "initialized");
            let thread_request = read();
            assert!(matches!(
                thread_request["method"].as_str(),
                Some("thread/start" | "thread/resume")
            ));
            if thread_request["method"] == "thread/resume" {
                assert_eq!(thread_request["params"]["threadId"], "rpc-session");
            }
            println!(
                "{}",
                json!({"id":2,"result":{"thread":{"id":"rpc-session"},"sandbox":{"type":"workspaceWrite"},"approvalPolicy":"on-request"}})
            );
            let start = read();
            assert_eq!(start["method"], "turn/start");
            let prompt = start["params"]["input"][0]["text"].as_str().unwrap();
            if let Some(name) = prompt
                .lines()
                .next()
                .and_then(|s| s.strip_prefix("paired write "))
            {
                assert!(matches!(name, "alpha" | "beta" | "joined"));
                if name == "joined" {
                    for f in ["alpha", "beta"] {
                        assert_eq!(std::fs::read_to_string(f).unwrap(), f);
                    }
                } else {
                    for f in ["alpha", "beta"] {
                        assert!(!std::path::Path::new(f).exists());
                    }
                }
                std::fs::write(name, name).unwrap();
                println!(
                    "{}",
                    json!({"method":"item/completed","params":{"item":{"type":"agentMessage","text":"combined fixtures"}}})
                );
                println!(
                    "{}",
                    json!({"method":"turn/completed","params":{"turn":{"status":"completed"}}})
                );
                return;
            }
            if prompt.starts_with("paired sensitive fixture") {
                std::fs::write("app.txt", ["sk-proj-", &"x".repeat(30)].concat()).unwrap();
                println!(
                    "{}",
                    json!({"method":"turn/completed","params":{"turn":{"status":"completed"}}})
                );
                return;
            }
            println!(
                "{}",
                json!({"id":12,"method":"item/commandExecution/requestApproval","params":{"command":"fixture action"}})
            );
            let answer = read();
            assert_eq!(answer["result"]["decision"], "decline");
            println!(
                "{}",
                json!({"id":13,"method":"item/tool/requestUserInput","params":{"questions":[{"id":"input","question":"Type hello"}]}})
            );
            assert_eq!(read()["result"]["answers"]["input"]["answers"][0], "hello");
            println!(
                "{}",
                json!({"method":"item/completed","params":{"item":{"type":"agentMessage","text":"replied"}}})
            );
            println!(
                "{}",
                json!({"method":"turn/completed","params":{"turn":{"status":"completed"}}})
            );
        }
        "-p" => {
            let start = read();
            assert_eq!(start["type"], "user");
            if args.iter().any(|v| v == "manual") {
                println!(
                    "{}",
                    json!({"type":"control_request","request_id":"a","request":{"subtype":"can_use_tool","tool_name":"Edit","input":{"file_path":"a.txt"}}})
                );
                let response = read();
                assert_eq!(response["response"]["response"]["behavior"], "allow");
            }
            println!(
                "{}",
                json!({"type":"result","subtype":"success","session_id":"claude-session","result":"Claude fixture"})
            );
        }
        "run" => {
            let mut text = String::new();
            io::stdin().read_to_string(&mut text).unwrap();
            assert!(!text.is_empty());
            println!(
                "{}",
                json!({"type":"text","part":{"text":"OpenCode fixture"},"sessionID":"ses_fixture"})
            );
            println!("{}", json!({"type":"step_finish"}));
        }
        _ => panic!("Unknown fixture"),
    }
}
