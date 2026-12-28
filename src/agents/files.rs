//! Changes to people's config files. A [`Plan`] collects every change first and then writes them. If we can't
//! read one of the files, we write nothing.
//!
//! Before the first change to a person's file, setup makes a backup next to it. `--undo` removes only our part.
//! If nothing else changed since then, it restores the backup.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::Change;
use super::json::Doc;

/// A text in every file that is completely ours. Without it, we take the file for a person's and don't touch
/// it.
pub const MARK: &str = "github.com/petroud/agentboard";
// Our part of a person's Markdown file is between these two lines.
const START: &str = "<!-- agentboard:start -->";
const END: &str = "<!-- agentboard:end -->";

/// The text of a file, or `None` if there is no such file.
pub fn read(path: &Path) -> Result<Option<String>> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(
            String::from_utf8(b)
                .ok()
                .with_context(|| format!("{} is not UTF-8 text; left as it is", path.display()))?,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("can't read {}", path.display())),
    }
}

pub fn read_json(path: &Path) -> Result<Option<Doc>> {
    let Some(text) = read(path)? else { return Ok(None) };
    let doc = Doc::parse(&text).with_context(|| {
        format!("{} is not valid JSON, so it is left as it is. Fix it and try again", path.display())
    })?;
    Ok(Some(doc))
}

pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".agentboard-backup");
    path.with_file_name(name)
}

/// One change in a [`Plan`].
enum Step {
    /// `before` is the text of the file when we made the plan. If the file changed since, we don't write.
    Write {
        path: PathBuf,
        before: Option<String>,
        after: String,
        backup: bool,
        note: String,
    },
    Remove {
        path: PathBuf,
        note: String,
    },
    /// Put the backup back.
    Restore {
        path: PathBuf,
    },
    /// Change nothing and report this.
    Say(Change),
}

/// The changes of one setup, or of one undo.
#[derive(Default)]
pub struct Plan {
    steps: Vec<Step>,
}

impl Plan {
    /// Change a person's file. If our part is already in it (`ours`), this makes no backup, because the first
    /// change made one.
    pub fn edit(&mut self, path: &Path, before: Option<String>, after: String, ours: bool, note: &str) {
        if before.as_deref() == Some(after.as_str()) {
            return self.say(path, "unchanged", note);
        }
        let backup = before.is_some() && !ours;
        self.steps.push(Step::Write { path: path.into(), before, after, backup, note: note.into() });
    }

    /// Remove our part from a person's file. `after` is the text without it, and `empty` means that nothing
    /// else is in the file. `same` compares the rest with a backup. If they are equal, the person gets the
    /// original back byte by byte.
    pub fn undo(&mut self, path: &Path, before: String, after: String, empty: bool, same: impl Fn(&str) -> bool) {
        match read(&backup_path(path)) {
            Ok(Some(b)) if same(&b) => self.steps.push(Step::Restore { path: path.into() }),
            Ok(Some(_)) => {
                let note = format!("it changed since setup, so {} stays", backup_path(path).display());
                self.steps.push(Step::Write { path: path.into(), before: Some(before), after, backup: false, note });
            }
            _ if empty => self.steps.push(Step::Remove { path: path.into(), note: String::new() }),
            _ => self.steps.push(Step::Write {
                path: path.into(),
                before: Some(before),
                after,
                backup: false,
                note: String::new(),
            }),
        }
    }

    /// Write a file that is completely ours. If a person's file is in its place, that file stays.
    pub fn own(&mut self, path: &Path, text: &str, note: &str) -> Result<()> {
        let before = read(path)?;
        if before.as_deref().is_some_and(|b| !b.contains(MARK)) {
            self.say(
                path,
                "kept",
                "not from agentboard, so left as it is; move it away and run setup again to get ours",
            );
        } else {
            self.edit(path, before, text.to_string(), true, note);
        }
        Ok(())
    }

    /// Remove a file that is completely ours.
    pub fn disown(&mut self, path: &Path) -> Result<()> {
        if read(path)?.is_some_and(|b| b.contains(MARK)) {
            self.steps.push(Step::Remove { path: path.into(), note: String::new() });
        }
        Ok(())
    }

    /// Report something about a file without a change to it.
    pub fn say(&mut self, path: &Path, what: &'static str, note: &str) {
        self.steps.push(Step::Say(Change { path: path.into(), what, note: note.into() }));
    }

    /// Make the changes and report them. With `dry_run`, only report them.
    pub fn apply(self, dry_run: bool) -> Result<Vec<Change>> {
        // Look for files that we can't write before we write the first one.
        for s in &self.steps {
            if let Step::Write { path, .. } | Step::Remove { path, .. } | Step::Restore { path } = s {
                writable(path)?;
            }
        }
        let mut out = Vec::new();
        for s in self.steps {
            match s {
                Step::Say(c) => out.push(c),
                Step::Write { path, before, after, backup, note } => {
                    if read(&path)? != before {
                        bail!("{} changed while setup was running; run it again", path.display());
                    }
                    let to = backup_path(&path);
                    if backup && !to.exists() {
                        if !dry_run {
                            std::fs::copy(&path, &to)
                                .with_context(|| format!("can't make a backup at {}", to.display()))?;
                        }
                        out.push(Change { path: to, what: "backup", note: "your file as it was".into() });
                    }
                    if !dry_run {
                        write(&path, &after)?;
                    }
                    out.push(Change { path, what: if before.is_some() { "updated" } else { "created" }, note });
                }
                Step::Remove { path, note } => {
                    if !dry_run {
                        std::fs::remove_file(&path).with_context(|| format!("can't remove {}", path.display()))?;
                        remove_empty_folder(&path);
                    }
                    out.push(Change { path, what: "removed", note });
                }
                Step::Restore { path } => {
                    let from = backup_path(&path);
                    if !dry_run {
                        let text = read(&from)?.context("the backup is gone")?;
                        write(&path, &text)?;
                        std::fs::remove_file(&from).ok();
                    }
                    out.push(Change { path, what: "updated", note: "as it was before setup".into() });
                }
            }
        }
        Ok(out)
    }
}

/// Remove the folder of our skill after its file. A folder with other files in it stays.
fn remove_empty_folder(file: &Path) {
    if let Some(dir) = file.parent()
        && dir.file_name().is_some_and(|n| n == "agentboard")
    {
        std::fs::remove_dir(dir).ok(); // fails when it is not empty
    }
}

/// The real file behind a symbolic link. Some people link their config files into a dotfiles repo.
fn target(path: &Path) -> PathBuf {
    let mut at = path.to_path_buf();
    for _ in 0..32 {
        match std::fs::read_link(&at) {
            Ok(to) => at = at.parent().unwrap_or(Path::new("")).join(to),
            Err(_) => break,
        }
    }
    at
}

fn writable(path: &Path) -> Result<()> {
    if std::fs::metadata(target(path)).is_ok_and(|m| m.permissions().readonly()) {
        bail!("{} is read-only, so it is left as it is", path.display());
    }
    Ok(())
}

/// Write a file completely or not at all. This keeps the permissions of the file, and a link stays a link.
fn write(path: &Path, text: &str) -> Result<()> {
    let to = target(path);
    let act = || -> std::io::Result<()> {
        let dir = to.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(
            ".{}.agentboard-{}",
            to.file_name().unwrap_or_default().to_string_lossy(),
            std::process::id()
        ));
        let result = (|| {
            let old = std::fs::metadata(&to);
            let mut new = std::fs::OpenOptions::new();
            new.write(true).create(true).truncate(true);
            // The file may contain keys, so other accounts must not be able to read the temporary copy.
            #[cfg(unix)]
            if old.is_ok() {
                std::os::unix::fs::OpenOptionsExt::mode(&mut new, 0o600);
            }
            let mut f = new.open(&tmp)?;
            f.write_all(text.as_bytes())?;
            if let Ok(m) = old {
                f.set_permissions(m.permissions())?;
            }
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, &to)
        })();
        if result.is_err() {
            std::fs::remove_file(&tmp).ok();
        }
        result
    };
    act().with_context(|| format!("can't write {}", path.display()))
}

/// Our lines in a person's Markdown file, between two HTML comments.
pub struct Block<'a>(pub &'a str);

impl Block<'_> {
    /// Where our lines start and end.
    fn span(path: &Path, text: &str) -> Result<Option<(usize, usize)>> {
        let Some(a) = text.find(START) else { return Ok(None) };
        let Some(n) = text[a..].find(END) else {
            bail!(
                "{} has \"{START}\" without \"{END}\", so it is left as it is. Remove that part and try again",
                path.display()
            );
        };
        Ok(Some((a, a + n + END.len())))
    }

    fn lines(&self) -> String {
        format!("{START}\n{}\n{END}", self.0.trim())
    }

    pub fn install(&self, plan: &mut Plan, path: &Path, note: &str) -> Result<()> {
        let before = read(path)?;
        let text = before.clone().unwrap_or_default();
        let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let block = self.lines().replace('\n', nl);
        let (after, ours) = match Self::span(path, &text)? {
            Some((a, b)) => (format!("{}{block}{}", &text[..a], &text[b..]), true),
            None if text.trim().is_empty() => (format!("{block}{nl}"), false),
            None => (format!("{text}{}{nl}{block}{nl}", if text.ends_with('\n') { "" } else { nl }), false),
        };
        plan.edit(path, before, after, ours, note);
        Ok(())
    }

    pub fn uninstall(plan: &mut Plan, path: &Path) -> Result<()> {
        let Some(text) = read(path)? else { return Ok(()) };
        let Some((a, b)) = Self::span(path, &text)? else { return Ok(()) };
        let head = text[..a].trim_end_matches(['\r', '\n']);
        let tail = text[b..].trim_start_matches(['\r', '\n']);
        let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let after = match (head.is_empty(), tail.is_empty()) {
            (true, _) => tail.to_string(),
            (_, true) => format!("{head}{nl}"),
            _ => format!("{head}{nl}{nl}{tail}"),
        };
        let rest = after.trim().replace("\r\n", "\n");
        let empty = rest.is_empty();
        plan.undo(path, text, after, empty, |backup| backup.trim().replace("\r\n", "\n") == rest);
        Ok(())
    }
}
