//! Tests of the setup for each agent and of the hook formats. They run on a temporary home folder and never
//! touch the real config of an agent.
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::*;

/// Run a hook with a fake board that answers `says`. Returns the reply and the call that the board got.
fn ask(
    agent: &str,
    mode: Option<&str>,
    input: Value,
    says: Option<&str>,
    env: &[(&str, &str)],
) -> (Reply, Option<Call>) {
    let seen = RefCell::new(None);
    let note = |c: &Call| {
        *seen.borrow_mut() = Some(c.clone());
        says.map(String::from)
    };
    let host = Host {
        env: &|k| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()),
        run: &note,
        wait: &|c, max| {
            assert!(max > Duration::from_secs(3000) && max < Duration::from_secs(6 * 3600) && c.event == Event::Idle);
            note(c)
        },
        exe: None,
    };
    let r = respond(agent, mode, &input.to_string(), &host);
    (r, seen.into_inner())
}

fn out(stdout: Value) -> Reply {
    Reply { stdout: format!("{stdout}\n"), ..Reply::default() }
}

fn with(mut v: Value, more: Value) -> Value {
    v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    v
}

// --- Hooks ------------------------------------------------------------------------------

/// Claude Code and Codex send and expect nearly the same.
#[test]
fn claude_and_codex_hooks() {
    let base = json!({"session_id": "5f2c-1", "cwd": "/w/web", "transcript_path": null, "permission_mode": "default"});
    for agent in ["claude", "codex"] {
        for (event, more, expect, fresh) in [
            ("SessionStart", json!({"source": "startup"}), Event::Start, true),
            ("SessionStart", json!({"source": "clear"}), Event::Start, true),
            ("SessionStart", json!({"source": "compact"}), Event::Start, true),
            ("SessionStart", json!({"source": "fork"}), Event::Start, true),
            ("SessionStart", json!({"source": "resume"}), Event::Start, false),
            ("UserPromptSubmit", json!({"prompt": "hi"}), Event::Prompt, false),
            (
                "PostToolUse",
                json!({"tool_name": "Bash", "tool_input": {"command": "ls"}, "tool_response": {}}),
                Event::Tool,
                false,
            ),
        ] {
            let input = with(with(base.clone(), json!({"hook_event_name": event})), more);
            let (r, call) = ask(agent, None, input.clone(), Some("new \"text\"\n"), &[("PATH", "")]);
            let hint = if agent == "codex" && fresh { codex::AGENT.hint } else { "" };
            let text = format!("new \"text\"\n{hint}");
            assert_eq!(r, out(json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": text}})));
            let call = call.unwrap();
            assert_eq!((call.agent, call.event, call.fresh), (agent, expect, fresh));
            assert_eq!((call.session.as_str(), call.cwd.as_path()), ("5f2c-1", Path::new("/w/web")));
            assert_eq!(ask(agent, None, input.clone(), None, &[]).0, Reply::default());
            // A subagent gets no messages, because they are for the session that started it.
            let (r, call) =
                ask(agent, None, with(input, json!({"agent_id": "a1", "agent_type": "Explore"})), Some("x"), &[]);
            assert!(r == Reply::default() && call.is_none());
        }
        let end = with(base.clone(), json!({"hook_event_name": "SessionEnd", "reason": "other"}));
        let (r, call) = ask(agent, None, end, Some("lost"), &[]);
        assert_eq!((r, call.unwrap().event), (Reply::default(), Event::End));
    }
}

#[test]
fn an_idle_claude_is_woken_by_exit_code_2() {
    let stop = json!({"session_id": "s1", "cwd": "/w", "hook_event_name": "Stop", "stop_hook_active": true, "last_assistant_message": "Done."});
    let (r, call) = ask("claude", Some("wait"), stop.clone(), Some("No such file, says Bob"), &[]);
    assert_eq!((r.code, r.stderr.as_str()), (2, "No such file, says Bob"));
    assert!(!r.stdout.trim().is_empty());
    assert_eq!(call.unwrap().event, Event::Idle);
    assert_eq!(ask("claude", Some("wait"), stop.clone(), None, &[]).0, Reply::default());
    // A script that runs `claude -p` must not hang: Claude Code waits for this hook to end.
    for one_shot in [
        ("CLAUDE_CODE_SESSION_ATTENDED", "0"),
        ("CLAUDE_CODE_ENTRYPOINT", "sdk-cli"),
        ("CLAUDE_CODE_ENTRYPOINT", "sdk-ts"),
    ] {
        assert!(ask("claude", Some("wait"), stop.clone(), Some("x"), &[one_shot]).1.is_none());
    }
    let person = [("CLAUDE_CODE_SESSION_ATTENDED", "1"), ("CLAUDE_CODE_ENTRYPOINT", "cli")];
    assert!(ask("claude", Some("wait"), stop.clone(), Some("x"), &person).1.is_some());
    // Without `wait`, the hook would delay the end of the turn.
    assert!(ask("claude", None, stop, Some("x"), &[]).1.is_none());
}

#[test]
fn codex_goes_on_when_something_waits() {
    let stop = |active: bool| json!({"session_id": "s1", "cwd": "/w", "hook_event_name": "Stop", "stop_hook_active": active, "last_assistant_message": null});
    let (r, call) = ask("codex", None, stop(false), Some("a message"), &[]);
    assert_eq!(r, out(json!({"decision": "block", "reason": "a message"})));
    assert_eq!(call.unwrap().event, Event::Idle);
    assert!(ask("codex", None, stop(true), Some("a message"), &[]).1.is_none());
    assert!(ask("codex", Some("wait"), stop(false), Some("a message"), &[]).1.is_none());
}

#[test]
fn antigravity_hooks() {
    let base = json!({"conversationId": "c1", "rootConversationId": "c1", "workspacePaths": ["/w/web"], "transcriptPath": "/t"});
    let of = |more: Value| with(base.clone(), more);
    let inject = out(json!({"injectSteps": [{"systemMessage": {"systemMessage": "news"}}]}));
    let go_on = out(json!({"decision": "continue", "reason": "news"}));
    for (input, event, reply) in [
        (of(json!({"hookEventName": "SessionStart"})), Event::Start, &inject),
        (
            of(json!({"hookEventName": "PreInvocation", "invocationNum": 0, "initialNumSteps": 1})),
            Event::Prompt,
            &inject,
        ),
        (of(json!({"hookEventName": "PreInvocation", "invocationNum": 3})), Event::Tool, &inject),
        (
            of(
                json!({"hookEventName": "Stop", "terminationReason": "NO_TOOL_CALL", "fullyIdle": true, "continuationActive": false}),
            ),
            Event::Idle,
            &go_on,
        ),
    ] {
        let (r, call) = ask("antigravity", None, input.clone(), Some("news"), &[("PATH", "")]);
        assert_eq!(&r, reply);
        let call = call.unwrap();
        assert_eq!((call.event, call.fresh, call.cwd.as_path()), (event, event == Event::Start, Path::new("/w/web")));
        assert_eq!(ask("antigravity", None, input, None, &[]).0.stdout, "{}\n");
    }
    for skipped in [
        json!({"hookEventName": "PreInvocation", "rootConversationId": "c0"}),
        json!({"hookEventName": "Stop", "continuationActive": true}),
        json!({"hookEventName": "Stop", "terminationReason": "USER_CANCELED"}),
        json!({"hookEventName": "Stop", "terminationReason": "TERMINATION_REASON_ERROR"}),
        json!({"hookEventName": "PostToolUse"}),
    ] {
        let (r, call) = ask("antigravity", None, of(skipped), Some("news"), &[]);
        assert!(r.stdout == "{}\n" && call.is_none());
    }
    // If the hook gives the working folder, that is more exact than the workspace.
    assert_eq!(
        ask("antigravity", None, of(json!({"hookEventName": "SessionStart", "cwd": "/w/api"})), None, &[])
            .1
            .unwrap()
            .cwd,
        Path::new("/w/api")
    );
}

#[test]
fn opencode_hooks() {
    for (name, event) in
        [("start", Event::Start), ("prompt", Event::Prompt), ("tool", Event::Tool), ("end", Event::End)]
    {
        let input = json!({"event": name, "session": "ses_1", "cwd": "/w", "fresh": name == "start"});
        let (r, call) = ask("opencode", None, input, Some("news"), &[("PATH", "")]);
        assert_eq!(r, out(json!({"text": "news"})));
        assert_eq!((call.as_ref().unwrap().event, call.unwrap().fresh), (event, event == Event::Start));
    }
    let idle = json!({"event": "idle", "session": "ses_1", "cwd": "/w"});
    assert_eq!(ask("opencode", Some("wait"), idle, Some("news"), &[]).0, out(json!({"text": "news"})));
}

#[test]
fn a_hook_never_fails_a_session() {
    let quiet = Host { env: &|_| None, run: &|_| panic!("asked"), wait: &|_, _| panic!("asked"), exe: None };
    for agent in ["claude", "codex", "antigravity", "opencode", "other", ""] {
        let nothing = if agent == "antigravity" { "{}\n" } else { "" };
        for input in
            ["", "nope", "[]", "{}", "null", "{\"hook_event_name\":7}", "{\"hook_event_name\":\"SessionStart\"}"]
        {
            let r = respond(agent, None, input, &quiet);
            assert_eq!((r.stdout.as_str(), r.stderr.as_str(), r.code), (nothing, "", 0), "{agent} {input}");
        }
        assert_eq!(respond(agent, Some("other"), "{}", &quiet), Reply::default());
    }
    for id in ["", "../../x", "a b", "a\nb", "$(id)", ".hidden", &"x".repeat(129)] {
        let input = json!({"hook_event_name": "SessionStart", "session_id": id, "cwd": "/"}).to_string();
        assert_eq!(respond("claude", None, &input, &quiet), Reply::default());
    }
}

#[test]
fn says_where_agentboard_is_when_it_is_not_on_the_path() {
    let host = Host {
        env: &|_| None,
        run: &|_| Some("Briefing\n".into()),
        wait: &|_, _| None,
        exe: Some("/opt/my tools/agentboard".into()),
    };
    let text = |source: &str| {
        let input =
            json!({"hook_event_name": "SessionStart", "session_id": "s", "cwd": "/", "source": source}).to_string();
        let v: Value = serde_json::from_str(&respond("codex", None, &input, &host).stdout).unwrap();
        v["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_string()
    };
    let program = groups::shell(Path::new("/opt/my tools/agentboard"), "");
    assert_eq!(
        text("startup"),
        format!("Briefing\n{}\nIf `agentboard` is not found, run it as {}\n", codex::AGENT.hint, program.trim())
    );
    assert_eq!(text("resume"), "Briefing\n");
}

#[test]
fn claude_sessions_know_who_they_are() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("env.sh");
    let name = file.display().to_string();
    let start = |id: &str, exe: Option<&str>| {
        let env = |k: &str| (k == "CLAUDE_ENV_FILE").then(|| name.clone());
        claude::export(id, &Host { env: &env, run: &|_| None, wait: &|_, _| None, exe: exe.map(PathBuf::from) });
        fs::read_to_string(&file).unwrap()
    };
    assert_eq!(start("s1", None), "export AGENTBOARD_SESSION=s1\nexport AGENTBOARD_AGENT=claude\n");
    assert_eq!(start("s1", None), "export AGENTBOARD_SESSION=s1\nexport AGENTBOARD_AGENT=claude\n");
    // The person cleared the session and then resumed it. The last line counts.
    start("s2", None);
    assert!(start("s1", None).ends_with(
        "SESSION=s2\nexport AGENTBOARD_AGENT=claude\nexport AGENTBOARD_SESSION=s1\nexport AGENTBOARD_AGENT=claude\n"
    ));
    fs::write(&file, "export A=1").unwrap();
    let text = start("s1", Some("/opt/it's mine/agentboard"));
    if cfg!(unix) {
        assert_eq!(
            text,
            "export A=1\nexport AGENTBOARD_SESSION=s1\nexport AGENTBOARD_AGENT=claude\nexport PATH=\"$PATH\":'/opt/it'\\''s mine'\n"
        );
        assert_eq!(start("s1", Some("/opt/it's mine/agentboard")), text);
        let run = format!(". '{name}'; echo \"$AGENTBOARD_SESSION $PATH\"");
        let out = std::process::Command::new("sh").args(["-c", &run]).env("PATH", "/bin").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "s1 /bin:/opt/it's mine\n");
    }
}

#[test]
fn the_plugin_keeps_quiet_next_to_setup() {
    let home = tempfile::tempdir().unwrap();
    let o = options(home.path());
    let dir = home.path().join(".claude").display().to_string();
    let env = [("AGENTBOARD_PLUGIN", "1"), ("CLAUDE_CONFIG_DIR", dir.as_str())];
    let prompt = json!({"hook_event_name": "UserPromptSubmit", "session_id": "s", "cwd": "/"});
    assert!(ask("claude", None, prompt.clone(), Some("x"), &env).1.is_some());
    install("claude", &o).unwrap();
    assert!(ask("claude", None, prompt.clone(), Some("x"), &env).1.is_none());
    assert!(ask("claude", None, prompt, Some("x"), &env[1..]).1.is_some());
}

#[test]
fn the_session_a_command_runs_in() {
    let of = |vars: &[(&str, &str)]| session_from(&|k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()));
    let is = |a: &str, s: &str| Some((a.to_string(), s.to_string()));
    assert_eq!(of(&[]), None);
    assert_eq!(
        of(&[("AGENTBOARD_SESSION", "s1"), ("AGENTBOARD_AGENT", "claude"), ("CODEX_SESSION_ID", "c")]),
        is("claude", "s1")
    );
    assert_eq!(of(&[("AGENTBOARD_SESSION", "s1")]), is("agent", "s1"));
    assert_eq!(of(&[("AGENTBOARD_SESSION", ""), ("CLAUDE_CODE_SESSION_ID", "s2")]), is("claude", "s2"));
    assert_eq!(of(&[("CODEX_THREAD_ID", "sub"), ("CODEX_SESSION_ID", "root")]), is("codex", "root"));
    assert_eq!(of(&[("OPENCODE_SESSION_ID", "ses_1")]), is("opencode", "ses_1"));
    assert_eq!(of(&[("ANTIGRAVITY_CONVERSATION_ID", "c-1")]), is("antigravity", "c-1"));
    assert_eq!(of(&[("AGENTBOARD_SESSION", "a b; rm")]), None);
}

// --- Setup ------------------------------------------------------------------------------

const IDS: [&str; 4] = ["claude", "codex", "antigravity", "opencode"];

fn options(home: &Path) -> Options {
    let bin = home.join(".agentboard/bin/agentboard");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::write(&bin, "").unwrap();
    Options::at(home, bin, false)
}

/// Every file in the home folder except the program itself, with its text.
fn files(home: &Path) -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() && !p.is_symlink() { walk(&p, out) } else { out.push(p) }
        }
    }
    let mut all = vec![];
    walk(home, &mut all);
    all.sort();
    let name = |p: &PathBuf| p.strip_prefix(home).unwrap().display().to_string().replace('\\', "/");
    all.iter()
        .filter(|p| !p.ends_with(".agentboard/bin/agentboard"))
        .map(|p| (name(p), fs::read_to_string(p).unwrap_or_default()))
        .collect()
}

fn put(home: &Path, name: &str, text: &str) -> PathBuf {
    let p = home.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, text).unwrap();
    p
}

fn whats(changes: &[Change]) -> Vec<&'static str> {
    changes.iter().map(|c| c.what).collect()
}

fn parse(p: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
}

#[test]
fn a_new_home_and_back() {
    for id in IDS {
        let home = tempfile::tempdir().unwrap();
        let mut o = options(home.path());
        assert!(!status(id, &o).installed);
        o.dry_run = true;
        let planned = install(id, &o).unwrap();
        assert!(files(home.path()).is_empty(), "a dry run writes nothing");
        o.dry_run = false;
        assert_eq!(install(id, &o).unwrap(), planned);
        assert!(planned.iter().all(|c| c.what == "created"));
        let after = files(home.path());
        assert_eq!(after.len(), planned.len());

        let s = status(id, &o);
        assert!(s.installed && !s.outdated, "{id}: {:?}", s.problems);
        assert!(install(id, &o).unwrap().iter().all(|c| c.what == "unchanged"));
        assert_eq!(files(home.path()), after);

        assert!(uninstall(id, &o).unwrap().iter().all(|c| c.what == "removed"));
        assert!(files(home.path()).is_empty(), "{id}: {:?}", files(home.path()));
        assert!(uninstall(id, &o).unwrap().is_empty());
        assert!(!status(id, &o).installed);
    }
    assert!(
        install("cursor", &options(tempfile::tempdir().unwrap().path()))
            .unwrap_err()
            .to_string()
            .contains("claude, codex")
    );
}

const SETTINGS: &str = r#"{
    "model": "opus",
    "hooks": {
        "PostToolUse": [
            {"matcher": "Edit|Write", "hooks": [{"type": "command", "command": "prettier --write"}]}
        ],
        "Stop": []
    },
    "unknown": {"a": [1, 2,3]}, "permissions": {"allow": ["Bash(ls:*)"]}
}"#;

#[test]
fn other_hooks_stay_and_undo_gives_every_byte_back() {
    for (id, name) in [
        ("claude", ".claude/settings.json"),
        ("codex", ".codex/hooks.json"),
        ("antigravity", ".gemini/config/hooks.json"),
    ] {
        for text in [
            SETTINGS.to_string(),
            SETTINGS.replace("    ", "\t") + "\n",
            SETTINGS.replace('\n', "\r\n"),
            SETTINGS.replace("\n", "").replace("    ", ""),
        ] {
            let home = tempfile::tempdir().unwrap();
            let o = options(home.path());
            let path = put(home.path(), name, &text);
            let before = files(home.path());
            assert!(whats(&install(id, &o).unwrap()).starts_with(&["backup", "updated"]));
            let v = parse(&path);
            assert_eq!(v["unknown"], json!({"a": [1, 2, 3]}));
            assert_eq!(v["hooks"]["PostToolUse"][0]["hooks"][0]["command"], "prettier --write");
            if id != "antigravity" {
                assert_eq!(v["hooks"]["PostToolUse"].as_array().unwrap().len(), 2);
                assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 1);
            }
            assert!(
                fs::read_to_string(&path).unwrap().contains(r#"prettier --write"}]}"#),
                "their lines are not reformatted"
            );
            let once = files(home.path());
            install(id, &o).unwrap();
            assert_eq!(files(home.path()), once);
            uninstall(id, &o).unwrap();
            assert_eq!(files(home.path()), before);
        }
    }
}

#[test]
fn what_changed_since_setup_stays() {
    let home = tempfile::tempdir().unwrap();
    let o = options(home.path());
    let path = put(home.path(), ".claude/settings.json", SETTINGS);
    install("claude", &o).unwrap();
    let edited = fs::read_to_string(&path).unwrap().replace("\"opus\"", "\"sonnet\"");
    fs::write(&path, edited).unwrap();
    let changes = uninstall("claude", &o).unwrap();
    assert!(changes[0].note.contains("agentboard-backup"));
    let mut expect: Value = serde_json::from_str(SETTINGS).unwrap();
    expect["model"] = json!("sonnet");
    expect["hooks"].as_object_mut().unwrap().shift_remove("Stop");
    assert_eq!(parse(&path), expect);
    // A second setup must not replace the backup, which has the person's original.
    install("claude", &o).unwrap();
    assert_eq!(fs::read_to_string(home.path().join(".claude/settings.json.agentboard-backup")).unwrap(), SETTINGS);
}

#[test]
fn an_update_changes_ours_in_place() {
    for (id, name) in [("claude", ".claude/settings.json"), ("codex", ".codex/hooks.json")] {
        let home = tempfile::tempdir().unwrap();
        let mut o = options(home.path());
        install(id, &o).unwrap();
        // The user adds a hook after ours, and one next to it in the same group.
        let path = home.path().join(name);
        let mut v = parse(&path);
        let theirs = json!({"type": "command", "command": "notify-send done"});
        v["hooks"]["PostToolUse"][0]["hooks"].as_array_mut().unwrap().push(theirs.clone());
        v["hooks"]["PostToolUse"].as_array_mut().unwrap().push(json!({"hooks": [theirs]}));
        let again = v["hooks"]["Stop"][0].clone();
        v["hooks"]["Stop"].as_array_mut().unwrap().push(again);
        fs::write(&path, format!("{v:#}\n")).unwrap();

        o.binary = put(home.path(), "new place/agentboard", "");
        assert!(status(id, &o).outdated);
        install(id, &o).unwrap();
        let new = parse(&path);
        assert!(new["hooks"]["PostToolUse"][0]["hooks"][0]["command"].as_str().unwrap().contains("new place"));
        assert_eq!(new["hooks"]["PostToolUse"][0]["hooks"][1], theirs);
        assert_eq!(new["hooks"]["Stop"].as_array().unwrap().len(), 1, "a second copy of ours goes");
        assert!(!status(id, &o).outdated);
        uninstall(id, &o).unwrap();
        assert_eq!(parse(&path), json!({"hooks": {"PostToolUse": [{"hooks": [theirs]}, {"hooks": [theirs]}]}}));
    }
}

#[test]
fn a_file_that_does_not_parse_is_not_touched() {
    for (id, name, bad) in [
        ("claude", ".claude/settings.json", "{\"model\": \"opus\",}"),
        ("claude", ".claude/settings.json", "{\"hooks\": []}"),
        ("claude", ".claude/settings.json", "{\"hooks\": {\"Stop\": {}}}"),
        ("codex", ".codex/hooks.json", "// mine\n{}"),
        ("codex", ".codex/config.toml", "model = \n"),
        ("codex", ".codex/AGENTS.md", "x\n<!-- agentboard:start -->\nhalf"),
        ("antigravity", ".gemini/config/hooks.json", "{"),
        ("antigravity", ".gemini/config/hooks.json", "{\"agentboard\": {\"Stop\": [{\"command\": \"mine\"}]}}"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let o = options(home.path());
        let path = put(home.path(), name, bad);
        let before = files(home.path());
        let e = format!("{:#}", install(id, &o).unwrap_err()).replace('\\', "/");
        assert!(e.contains(&path.display().to_string().replace('\\', "/")), "{e}");
        assert_eq!(files(home.path()), before, "nothing else is written either");
        assert!(!status(id, &o).problems.is_empty());
    }
}

#[test]
fn someone_elses_skill_is_kept() {
    let home = tempfile::tempdir().unwrap();
    let o = options(home.path());
    put(home.path(), ".claude/skills/agentboard/SKILL.md", "my own");
    assert_eq!(whats(&install("claude", &o).unwrap()), ["created", "kept"]);
    let s = status("claude", &o);
    assert!(s.installed && !s.outdated);
    uninstall("claude", &o).unwrap();
    assert_eq!(files(home.path()), [(".claude/skills/agentboard/SKILL.md".to_string(), "my own".to_string())]);
}

#[cfg(unix)]
#[test]
fn links_and_permissions_stay() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let home = tempfile::tempdir().unwrap();
    let o = options(home.path());
    let real = put(home.path(), "dotfiles/claude.json", SETTINGS);
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    fs::create_dir_all(home.path().join(".claude")).unwrap();
    let link = home.path().join(".claude/settings.json");
    symlink("../dotfiles/claude.json", &link).unwrap();
    install("claude", &o).unwrap();
    assert!(link.is_symlink());
    assert!(fs::read_to_string(&real).unwrap().contains("asyncRewake"));
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&real), mode(&files::backup_path(&link))), (0o600, 0o600));
    assert_eq!(fs::read_dir(home.path().join("dotfiles")).unwrap().count(), 1, "nothing extra in their repo");
    uninstall("claude", &o).unwrap();
    assert!(link.is_symlink());
    assert_eq!(fs::read_to_string(&real).unwrap(), SETTINGS);

    fs::set_permissions(&real, fs::Permissions::from_mode(0o444)).unwrap();
    assert!(install("claude", &o).unwrap_err().to_string().contains("read-only"));
    assert!(!home.path().join(".claude/skills/agentboard").exists());
}

#[cfg(unix)]
#[test]
fn a_path_with_spaces_and_quotes_works() {
    use std::os::unix::fs::PermissionsExt;
    for name in
        ["my tools/agentboard", "it's/agentboard", "a$HOME \"b\"/agentboard", "plain/agentboard", "ünï/agentboard"]
    {
        let home = tempfile::tempdir().unwrap();
        let mut o = options(home.path());
        o.binary = put(home.path(), name, "#!/bin/sh\necho \"$@\"\n");
        fs::set_permissions(&o.binary, fs::Permissions::from_mode(0o755)).unwrap();
        for (id, file, at) in [
            ("codex", ".codex/hooks.json", "/hooks/Stop/0/hooks/0/command"),
            ("antigravity", ".gemini/config/hooks.json", "/agentboard/Stop/0/command"),
        ] {
            install(id, &o).unwrap();
            let command = parse(&home.path().join(file)).pointer(at).unwrap().as_str().unwrap().to_string();
            let out = std::process::Command::new("sh").args(["-c", &command]).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), format!("hook {id}\n"), "{command}");
            assert!(status(id, &o).installed && !status(id, &o).outdated);
            uninstall(id, &o).unwrap();
        }
    }
}

#[test]
fn knows_its_own_hooks_from_others() {
    let yes = [
        json!({"command": "/h/.agentboard/bin/agentboard", "args": ["hook", "codex"]}),
        json!({"command": "/h/.agentboard/bin/agentboard hook codex"}),
        json!({"command": "'/h/it'\\''s here/agentboard' hook codex"}),
        json!({"command": "'/h/it'\\'' s '\\'''\\'' here/agentboard' hook codex"}),
        json!({"command": "\"C:\\Users\\Jo Doe\\.agentboard\\bin\\agentboard.exe\" hook codex"}),
        json!({"command": "C:\\agentboard\\agentboard.exe hook codex wait"}),
        json!({"command": "agentboard hook codex"}),
    ];
    let no = [
        json!({"command": "agentboard hook claude"}),
        json!({"command": "agentboard status"}),
        json!({"command": "agentboard hook codex && say hi"}),
        json!({"command": "/x/myagentboard hook codex"}),
        json!({"command": "echo agentboard hook codex"}),
        json!({"command": "'unfinished"}),
        json!({"command": ""}),
        json!({"type": "prompt", "prompt": "agentboard hook codex"}),
        json!("agentboard hook codex"),
    ];
    assert!(yes.iter().all(|h| groups::ours(h, "codex")));
    assert_eq!(no.iter().find(|h| groups::ours(h, "codex")), None);
}

const CONFIG: &str = r#"# my codex
model = "gpt-5"   # the good one

[features]
hooks = true

# format after edits
[[hooks.PostToolUse]]
matcher = "^apply_patch$"

[[hooks.PostToolUse.hooks]]
type = "command"
command = 'fmt.sh'

[hooks.state."/x:stop:0:0"]
trusted_hash = "sha256:1"

[mcp_servers.docs] # keep
url = "https://example.com"
"#;

#[test]
fn codex_hooks_join_those_in_config_toml() {
    let home = tempfile::tempdir().unwrap();
    let mut o = options(home.path());
    let path = put(home.path(), ".codex/config.toml", CONFIG);
    let before = files(home.path());
    install("codex", &o).unwrap();
    assert!(!home.path().join(".codex/hooks.json").exists(), "Codex warns when both have hooks");
    let text = fs::read_to_string(&path).unwrap();
    let kept: Vec<&str> = CONFIG.lines().filter(|l| !text.lines().any(|t| t == *l)).collect();
    assert!(kept.is_empty(), "lost: {kept:?}");
    let doc: toml_edit::DocumentMut = text.parse().unwrap();
    for event in ["SessionStart", "UserPromptSubmit", "Stop", "SessionEnd"] {
        assert_eq!(doc["hooks"][event].as_array_of_tables().unwrap().len(), 1, "{event}");
    }
    let tools = doc["hooks"]["PostToolUse"].as_array_of_tables().unwrap();
    assert_eq!(tools.get(0).unwrap()["matcher"].as_str(), Some("^apply_patch$"));
    // Without the quotes, which a temporary folder on Windows needs.
    let ours = |text: &str| {
        let doc: toml_edit::DocumentMut = text.parse().unwrap();
        let tools = doc["hooks"]["PostToolUse"].as_array_of_tables().unwrap();
        tools.get(1).unwrap()["hooks"][0]["command"].as_str().unwrap().replace('"', "")
    };
    assert!(ours(&text).ends_with("agentboard hook codex"));
    assert_eq!(doc["mcp_servers"]["docs"]["url"].as_str(), Some("https://example.com"));
    assert!(status("codex", &o).installed);
    install("codex", &o).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), text);

    o.binary = put(home.path(), "new/agentboard", "");
    assert!(status("codex", &o).outdated);
    install("codex", &o).unwrap();
    assert!(ours(&fs::read_to_string(&path).unwrap()).ends_with("new/agentboard hook codex"));
    fs::remove_dir_all(home.path().join("new")).unwrap();
    uninstall("codex", &o).unwrap();
    assert_eq!(files(home.path()), before);

    // The person edited the file after setup. Only our part goes.
    install("codex", &o).unwrap();
    let edited = fs::read_to_string(&path).unwrap().replace("gpt-5", "gpt-6");
    fs::write(&path, edited).unwrap();
    uninstall("codex", &o).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), CONFIG.replace("gpt-5", "gpt-6"));
}

#[test]
fn codex_uses_hooks_json_otherwise() {
    for config in ["model = \"x\"\n", "[hooks.state.\"a\"]\ntrusted_hash = \"b\"\n", "hooks = { Stop = [] }\n"] {
        let home = tempfile::tempdir().unwrap();
        let o = options(home.path());
        let path = put(home.path(), ".codex/config.toml", config);
        install("codex", &o).unwrap();
        assert!(home.path().join(".codex/hooks.json").exists());
        assert_eq!(fs::read_to_string(path).unwrap(), config);
    }
}

#[test]
fn codex_says_when_hooks_wait_for_approval() {
    let home = tempfile::tempdir().unwrap();
    let o = options(home.path());
    install("codex", &o).unwrap();
    let problems = status("codex", &o).problems;
    assert!(problems.len() == 1 && problems[0].contains("approval of 5 new hooks"), "{problems:?}");
    let file = home.path().join(".codex/hooks.json").canonicalize().unwrap();
    let mut config = toml_edit::DocumentMut::new();
    config["hooks"]["state"] = toml_edit::table();
    for event in ["session_start", "user_prompt_submit", "post_tool_use", "stop", "session_end"] {
        config["hooks"]["state"][&format!("{}:{event}:0:0", file.display())]["trusted_hash"] =
            toml_edit::value("sha256:1");
    }
    put(home.path(), ".codex/config.toml", &config.to_string());
    assert!(status("codex", &o).problems.is_empty(), "{:?}", status("codex", &o).problems);
    put(home.path(), ".codex/config.toml", &format!("{config}\n[features]\nhooks = false\n"));
    put(home.path(), ".codex/AGENTS.override.md", "x");
    assert_eq!(status("codex", &o).problems.len(), 2);
}

#[test]
fn lines_in_agents_md() {
    for text in ["# Mine\n\nBe kind.\n", "# Mine", "# Mine\r\n\r\nBe kind.\r\n", "\n\n# Mine\n\n\n"] {
        let home = tempfile::tempdir().unwrap();
        let mut o = options(home.path());
        let path = put(home.path(), ".gemini/AGENTS.md", text);
        let before = files(home.path());
        install("antigravity", &o).unwrap();
        let new = fs::read_to_string(&path).unwrap();
        assert!(
            new.starts_with(text) && new.contains("<!-- agentboard:start -->") && new.contains("agentboard claim TASK")
        );
        assert_eq!(new.contains("\r\n"), text.contains("\r\n"));
        // The text that a person added below our lines is still there after an update.
        fs::write(&path, format!("{new}\nMore.\n")).unwrap();
        o.binary = put(home.path(), "x/agentboard", "");
        install("antigravity", &o).unwrap();
        let newer = fs::read_to_string(&path).unwrap();
        assert!(
            newer.ends_with("\nMore.\n")
                && newer.contains("x/agentboard")
                && newer.matches("agentboard:start").count() == 1
        );
        fs::remove_dir_all(home.path().join("x")).unwrap();
        fs::write(&path, newer.replace("\nMore.\n", "")).unwrap();
        uninstall("antigravity", &o).unwrap();
        assert_eq!(files(home.path()), before);
    }
}

#[test]
fn claude_problems() {
    let home = tempfile::tempdir().unwrap();
    let mut o = options(home.path());
    let path = put(
        home.path(),
        ".claude/settings.json",
        "{\"enabledPlugins\": {\"agentboard@agentboard\": true, \"other@x\": true}}\n",
    );
    let s = status("claude", &o);
    assert!(s.installed && !s.outdated && s.problems.is_empty(), "the plugin alone is enough");
    let changes = install("claude", &o).unwrap();
    assert!(changes[1].note.contains("plugin"));
    assert!(status("claude", &o).problems[0].contains("twice"));
    let mut v = parse(&path);
    v["enabledPlugins"]["agentboard@agentboard"] = json!(false);
    v["disableAllHooks"] = json!(true);
    fs::write(&path, v.to_string()).unwrap();
    o.binary = home.path().join("gone/agentboard");
    let problems = status("claude", &o).problems;
    assert!(
        problems.iter().any(|p| p.contains("disableAllHooks")) && problems.iter().any(|p| p.contains("is missing"))
    );
}

#[test]
fn finds_agents() {
    let home = tempfile::tempdir().unwrap();
    let o = options(home.path());
    let found = |path: &str| -> Vec<&str> {
        let path = path.to_string();
        detect_in(&o, &|k| (k == "PATH").then(|| path.clone())).into_iter().filter(|d| d.found).map(|d| d.id).collect()
    };
    assert!(found("").is_empty());
    fs::create_dir_all(home.path().join(".gemini")).unwrap();
    assert!(found("").is_empty(), "that may be Gemini CLI");
    fs::create_dir_all(home.path().join(".gemini/config")).unwrap();
    put(home.path(), ".codex/config.toml", "");
    assert_eq!(found(""), ["codex", "antigravity"]);
    let exe = if cfg!(windows) { "bin/claude.cmd" } else { "bin/claude" };
    let bin = put(home.path(), exe, "").parent().unwrap().display().to_string();
    assert_eq!(found(&bin), ["claude", "codex", "antigravity"]);
}

#[test]
fn codex_gets_its_rule_only_after_a_yes() {
    let home = tempfile::tempdir().unwrap();
    let mut o = options(home.path());
    let rule = home.path().join(".codex/rules/agentboard.rules");
    install("codex", &o).unwrap();
    assert!(!rule.exists());
    assert_eq!(missing_codex_rule(&o), Some(rule.clone()));

    o.codex_rule = true;
    install("codex", &o).unwrap();
    let text = fs::read_to_string(&rule).unwrap();
    assert!(text.contains(r#""claim""#) && text.contains(&json!(o.binary).to_string()), "{text}");
    for decides in ["approve", "rule", "setup", "key", "invite", "connect", "open"] {
        assert!(!text.contains(&format!("\"{decides}\"")), "{decides} is for people");
    }
    assert_eq!(missing_codex_rule(&o), None);

    // After that, setup keeps it in step without the flag.
    let mut later = options(home.path());
    later.binary = home.path().join("elsewhere/agentboard");
    assert!(status("codex", &later).outdated);
    install("codex", &later).unwrap();
    assert!(fs::read_to_string(&rule).unwrap().contains("elsewhere/agentboard"));
    uninstall("codex", &later).unwrap();
    assert!(!rule.exists());

    // A rule that somebody wrote by hand is theirs.
    put(home.path(), ".codex/rules/agentboard.rules", "# mine\n");
    install("codex", &o).unwrap();
    uninstall("codex", &o).unwrap();
    assert_eq!(fs::read_to_string(&rule).unwrap(), "# mine\n");
}

// --- Texts ------------------------------------------------------------------------------

#[test]
fn texts_are_in_step() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let get = |p: &str| fs::read_to_string(root.join(p)).unwrap().replace("\r\n", "\n");
    assert!(get("assets/rules/agent.md").split_whitespace().count() < 350, "every session reads it");
    let skill = get("skills/agentboard/SKILL.md");
    assert!(skill.starts_with("---\nname: agentboard\n") && skill.contains(files::MARK));
    assert_eq!(
        get("plugins/agentboard/skills/agentboard/SKILL.md"),
        skill,
        "copy skills/agentboard/SKILL.md into the plugin"
    );
    let plugin: Value = serde_json::from_str(&get("plugins/agentboard/.claude-plugin/plugin.json")).unwrap();
    assert_eq!(plugin["version"], env!("CARGO_PKG_VERSION"), "plugin.json needs the new version too");
    // The plugin asks for the same hooks as setup does.
    let hooks: Value = serde_json::from_str(&get("plugins/agentboard/hooks/hooks.json")).unwrap();
    let home = tempfile::tempdir().unwrap();
    install("claude", &options(home.path())).unwrap();
    let ours = parse(&home.path().join(".claude/settings.json"));
    let shape = |v: &Value| -> Vec<(String, Value, Value)> {
        let one = |(k, e): (&String, &Value)| {
            (k.clone(), e[0]["hooks"][0]["timeout"].clone(), e[0]["hooks"][0]["asyncRewake"].clone())
        };
        v["hooks"].as_object().unwrap().iter().map(one).collect()
    };
    assert_eq!(shape(&hooks), shape(&ours));
}

/// Runs the tests of the opencode plugin, which use fakes of both plugin interfaces. They wait on real timers,
/// so each interface gets its own test, and both run at the same time.
fn opencode_plugin(names: &str) {
    let test = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agents/opencode.test.mjs");
    match std::process::Command::new("node").args(["--test", "--test-name-pattern", names]).arg(test).output() {
        Ok(out) => assert!(
            out.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(e) => eprintln!("skipped, node does not start: {e}"),
    }
}

#[test]
fn opencode_plugin_version_1() {
    opencode_plugin("^1:");
}

#[test]
fn opencode_plugin_version_2_and_the_rest() {
    let all = include_str!("opencode.test.mjs").lines().filter_map(|l| l.strip_prefix("test(\""));
    let missed = all.filter(|name| !["1:", "2:", "a "].iter().any(|start| name.starts_with(start)));
    assert_eq!(missed.collect::<Vec<_>>(), [""; 0], "add these to one of the two patterns");
    opencode_plugin("^(2:|a )");
}
