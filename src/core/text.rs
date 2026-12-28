//! Cleans and checks what people and agents write.
//!
//! A text on the board can end up in a terminal, in a chat and in the context of a coding agent. So every
//! text goes through [`clean`] before we store it.

use super::{OpError, OpResult, invalid};

/// Make a text safe for a terminal and for an agent. This removes control characters, because they can change
/// what a terminal shows. It also removes invisible characters, because they can hide instructions that an
/// agent reads and a person does not see.
pub fn clean(s: &str) -> String {
    let s = s.replace("\r\n", "\n");
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let c = if matches!(c, '\u{2028}' | '\u{2029}') { '\n' } else { c };
        let before = out.chars().next_back().unwrap_or(' ');
        let keep = match c {
            '\n' | '\t' => true,
            c if c.is_control() => false,
            // Some scripts and emoji need the joiners and two of the variation selectors. There they come one
            // at a time and after a character that is not ASCII. In any other place, they can only hide
            // something.
            '\u{200C}' | '\u{200D}' => !before.is_ascii() && !matches!(before, '\u{200C}' | '\u{200D}'),
            '\u{FE0E}' | '\u{FE0F}' => {
                matches!(before, '0'..='9' | '#' | '*')
                    || !before.is_ascii() && !matches!(before, '\u{200C}' | '\u{200D}' | '\u{FE0E}' | '\u{FE0F}')
            }
            // Direction marks, zero-width characters and blank fillers.
            '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' => false,
            '\u{180B}'..='\u{180F}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' => false,
            '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}' => false,
            // The other variation selectors, and a block with invisible copies of the ASCII letters.
            '\u{FE00}'..='\u{FE0D}' | '\u{E0000}'..='\u{E0FFF}' => false,
            _ => true,
        };
        if keep {
            out.push(c);
        }
    }
    out
}

/// The name of an agent as one short word. It becomes part of labels that other agents trust, so it must not
/// look like more than a name.
pub fn agent(s: &str) -> String {
    let word = |c: &char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let s: String = s.trim().to_lowercase().chars().take_while(word).take(20).collect();
    if s.is_empty() { "agent".into() } else { s }
}

/// A clean text on one line, with single spaces and at most `max` characters.
pub fn line(s: &str, max: usize) -> String {
    let s = clean(s).split_whitespace().collect::<Vec<_>>().join(" ");
    clip(&s, max)
}

/// Cut a text to at most `max` characters. If this cuts something, the last character is `…`.
pub fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Split a message into subject, body and details. The form is that of a commit message. The body is for
/// people. The details come after a `---` line and are for agents.
pub fn split_message(text: &str) -> (String, String, String) {
    let text = clean(text);
    let mut lines = text.trim().lines();
    let subject = lines.next().unwrap_or("").trim().to_string();
    let rest: Vec<&str> = lines.collect();
    let (body, details) = split_details(&rest.join("\n"));
    if subject.chars().count() > 200 {
        // This is one long paragraph. Keep all of it as the body, and use its start as the subject.
        let body = if body.is_empty() { subject.clone() } else { format!("{subject}\n\n{body}") };
        return (clip(&subject, 140), body, details);
    }
    (subject, body, details)
}

/// Split at the first line of three or more dashes that is outside a code block.
pub fn split_details(body: &str) -> (String, String) {
    let lines: Vec<&str> = body.lines().collect();
    let is_rule = |l: &&str| l.trim().len() >= 3 && l.trim().chars().all(|c| c == '-');
    let mut fenced = false;
    let at = lines.iter().position(|l| {
        if l.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        !fenced && is_rule(l)
    });
    match at {
        Some(i) => (lines[..i].join("\n").trim().to_string(), lines[i + 1..].join("\n").trim().to_string()),
        None => (lines.join("\n").trim().to_string(), String::new()),
    }
}

/// A person's handle, such as `ada`. It may start with `@`.
pub fn handle(s: &str) -> OpResult<String> {
    let s = s.trim().trim_start_matches('@').to_lowercase();
    let ok = (1..=32).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && s.as_bytes()[0].is_ascii_alphanumeric();
    if ok { Ok(s) } else { Err(invalid("a handle is 1 to 32 letters, digits, - or _")) }
}

/// A project's id. The error calls it `what`.
pub fn slug(s: &str, what: &str) -> OpResult<String> {
    let s = s.trim().to_lowercase();
    let ok = (1..=48).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'))
        && s.as_bytes()[0].is_ascii_alphanumeric();
    if ok { Ok(s) } else { Err(invalid(format!("{what} is 1 to 48 letters, digits, '-', '_' or '.'"))) }
}

/// A repo's name, without the owner. It keeps its capitals, but `Web` and `web` are the same repo.
pub fn repo(s: &str) -> OpResult<String> {
    let s = s.trim().trim_end_matches(".git");
    let ok = (1..=100).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && s.bytes().any(|b| b.is_ascii_alphanumeric());
    if ok { Ok(s.to_string()) } else { Err(invalid("a repo name is letters, digits, '-', '_' or '.'")) }
}

/// A task's name. `123` and `#123` are the same issue. In any other name, characters that don't fit become
/// `-`, so that the same words always give the same task.
pub fn task(s: &str) -> OpResult<String> {
    let s = s.trim();
    let digits = s.strip_prefix('#').unwrap_or(s);
    if !digits.is_empty() && digits.len() <= 9 && digits.bytes().all(|b| b.is_ascii_digit()) {
        let number = digits.trim_start_matches('0');
        if number.is_empty() {
            return Err(invalid("issue numbers start at 1"));
        }
        return Ok(format!("#{number}"));
    }
    let mut out = String::new();
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() || out.len() > 80 {
        return Err(invalid("a task is an issue number (#123) or a short name like fix-login (up to 80 characters)"));
    }
    Ok(out)
}

/// The key of a task, which is the same everywhere: `web#123` or `web/fix-login`.
pub fn key(repo: &str, task: &str) -> String {
    if task.starts_with('#') { format!("{repo}{task}") } else { format!("{repo}/{task}") }
}

/// The repo and the task in `web#123`, `web/fix-login`, `#123` or `fix-login`. The last two have no repo.
pub fn parse_key(s: &str) -> (Option<String>, String) {
    let s = s.trim();
    if let Some((r, t)) = s.split_once('#') {
        // GitHub writes `owner/web#123`. The repo is `web`.
        let r = r.rsplit('/').next().unwrap_or(r);
        return ((!r.is_empty()).then(|| r.to_string()), format!("#{t}"));
    }
    match s.split_once('/') {
        Some((r, t)) if !r.is_empty() && !t.is_empty() => (Some(r.to_string()), t.to_string()),
        _ => (None, s.to_string()),
    }
}

/// Whether the text contains this key as a separate word. `web#12` is not in `web#123` or `cobweb#12`.
pub fn names(text: &str, key: &str) -> bool {
    let (text, key) = (text.to_lowercase(), key.to_lowercase());
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    text.match_indices(&key).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + key.len()..].chars().next();
        !before.is_some_and(|c| word(c) || c == '.') && !after.is_some_and(word)
    })
}

/// Refuse a text that seems to contain a key or a token. The board keeps messages and copies them to chat, so
/// it is hard to remove a secret later.
pub fn no_secrets(s: &str) -> Result<(), OpError> {
    // How a secret starts, what it is, and how many characters must follow before we count it as a real one.
    const PREFIXES: &[(&str, &str, usize)] = &[
        ("sk-ant-", "an Anthropic key", 20),
        ("sk-proj-", "an OpenAI key", 20),
        ("ghp_", "a GitHub token", 30),
        ("gho_", "a GitHub token", 30),
        ("ghs_", "a GitHub token", 30),
        ("github_pat_", "a GitHub token", 30),
        ("glpat-", "a GitLab token", 15),
        ("xoxb-", "a Slack token", 15),
        ("xoxp-", "a Slack token", 15),
        ("xapp-", "a Slack token", 15),
        ("AKIA", "an AWS key", 16),
        ("agentboard_", "an Agent Board key", 43),
        ("agentboard-web_", "an Agent Board key", 43),
    ];
    if s.contains("-----BEGIN") && s.contains("PRIVATE KEY") {
        return Err(invalid("this contains a private key; the board is not a place for secrets"));
    }
    for (prefix, what, min) in PREFIXES {
        for (i, _) in s.match_indices(prefix) {
            let tail = s[i + prefix.len()..]
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                .count();
            let starts = !s[..i].chars().next_back().is_some_and(char::is_alphanumeric);
            if starts && tail >= *min {
                return Err(invalid(format!("this contains {what}; the board is not a place for secrets")));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_split_like_commits() {
        assert_eq!(
            split_message("Ship it?\n\nTests pass.\n---\n- PR web#4"),
            ("Ship it?".into(), "Tests pass.".into(), "- PR web#4".into())
        );
        assert_eq!(split_message("  one line  ").0, "one line");
        let long = "word ".repeat(60);
        let (s, b, _) = split_message(&long);
        assert!(s.ends_with('…') && b == long.trim());
    }

    #[test]
    fn a_rule_inside_a_code_block_is_not_the_divider() {
        let (body, details) = split_details("```\n---\n```\ntext\n---\nmore");
        assert_eq!(body, "```\n---\n```\ntext");
        assert_eq!(details, "more");
    }

    #[test]
    fn terminal_escapes_are_removed() {
        assert_eq!(clean("a\u{1b}[31mb\u{202E}c\u{9b}d\te"), "a[31mbcd\te");
    }

    #[test]
    fn invisible_characters_stay_only_where_writing_needs_them() {
        for fine in ["👩‍💻", "❤️‍🔥", "🏳️‍🌈", "1️⃣ #️⃣", "می‌خواهم", "क्‍ष", "☎︎"]
        {
            assert_eq!(clean(fine), fine);
        }
        let bits = "\u{200C}\u{200D}\u{200D}\u{200C}\u{FE0F}\u{FE0E}";
        assert_eq!(clean(&format!("run{bits} it{bits}")), "run it");
        assert_eq!(clean(&format!("👍{bits}")), "👍\u{200C}");
    }

    #[test]
    fn tasks_and_keys() {
        assert_eq!(task("123").unwrap(), "#123");
        assert_eq!(task("#0123").unwrap(), "#123");
        assert_eq!(task("fix the login!").unwrap(), "fix-the-login");
        assert!(task("  ").is_err() && task("///").is_err());
        assert_eq!(parse_key("acme/web#12"), (Some("web".into()), "#12".into()));
        assert_eq!(parse_key("web/fix-login"), (Some("web".into()), "fix-login".into()));
        assert_eq!(parse_key("fix-login"), (None, "fix-login".into()));
    }

    #[test]
    fn a_key_is_named_only_as_a_word() {
        assert!(names("see web#12, please", "web#12"));
        assert!(names("acme/web#12", "web#12"));
        assert!(!names("web#123", "web#12"));
        assert!(!names("cobweb#12", "web#12"));
        assert!(names("on web/fix-login.", "web/fix-login"));
        assert!(!names("web/fix-login-page", "web/fix-login"));
    }

    #[test]
    fn secrets_are_refused() {
        assert!(no_secrets(&format!("token ghp_{}", "a".repeat(36))).is_err());
        assert!(no_secrets("-----BEGIN OPENSSH PRIVATE KEY-----").is_err());
        assert!(no_secrets("the ghp_ prefix is fine, and so is AKIA").is_ok());
    }
}
