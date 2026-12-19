use std::ffi::OsStr;
use std::fmt;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;

const FULL_CONTEXT: &str = "--unified=100000";
const MAX_PATCH_BYTES: usize = 4 * 1024 * 1024;
const HTTP_LOW_SPEED_LIMIT_BPS: &str = "1";
const HTTP_LOW_SPEED_TIMEOUT_SECS: &str = "60";
const LOG_FIELD_SEP: char = '\x1f';
const LOG_RECORD_SEP: char = '\x1e';
const ORDINARY_PATH_FIELD: usize = 7;
const RENAMED_PATH_FIELD: usize = 8;
const UNMERGED_PATH_FIELD: usize = 9;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GitError(String);

impl GitError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub(crate) type Result<T> = std::result::Result<T, GitError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChangeKind {
    Edited,
    New,
    Deleted,
    Renamed,
    Conflicted,
}

impl ChangeKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Edited => "Edited",
            Self::New => "New",
            Self::Deleted => "Deleted",
            Self::Renamed => "Renamed",
            Self::Conflicted => "Conflict",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Staged {
    No,
    Partly,
    Yes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    path: String,
    original: Option<String>,
    kind: ChangeKind,
    staged: Staged,
    tracked: bool,
}

impl Change {
    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    pub(crate) fn original(&self) -> Option<&str> {
        self.original.as_deref()
    }

    pub(crate) fn kind(&self) -> ChangeKind {
        self.kind
    }

    pub(crate) fn tracked(&self) -> bool {
        self.tracked
    }

    pub(crate) fn staged(&self) -> Staged {
        self.staged
    }

    pub(crate) fn set_staged(&mut self, staged: bool) {
        self.staged = if staged { Staged::Yes } else { Staged::No };
    }

    fn pathspecs(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.path.as_str()).chain(self.original.as_deref())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Status {
    branch: Option<String>,
    has_commits: bool,
    upstream: Option<String>,
    ahead: usize,
    behind: usize,
    has_remote: bool,
    changes: Vec<Change>,
}

impl Status {
    #[cfg(test)]
    pub(crate) fn parse_for_tests(output: &str) -> Self {
        parse_status(output)
    }

    pub(crate) fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    pub(crate) fn upstream(&self) -> Option<&str> {
        self.upstream.as_deref()
    }

    pub(crate) fn ahead(&self) -> usize {
        self.ahead
    }

    pub(crate) fn behind(&self) -> usize {
        self.behind
    }

    pub(crate) fn has_commits(&self) -> bool {
        self.has_commits
    }

    pub(crate) fn changes(&self) -> &[Change] {
        &self.changes
    }

    pub(crate) fn changes_mut(&mut self) -> &mut [Change] {
        &mut self.changes
    }

    pub(crate) fn change(&self, path: &str) -> Option<&Change> {
        self.changes.iter().find(|change| change.path == path)
    }

    pub(crate) fn can_push(&self) -> bool {
        self.branch.is_some()
            && self.has_commits
            && match self.upstream {
                Some(_) => self.ahead > 0,
                None => self.has_remote,
            }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RefLabel {
    Branch {
        name: String,
        current: bool,
    },
    Remote(String),
    Tag(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommitInfo {
    id: String,
    parents: Vec<String>,
    author: String,
    time: i64,
    subject: String,
    refs: Vec<RefLabel>,
    is_head: bool,
}

impl CommitInfo {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn short_id(&self) -> &str {
        &self.id[..self.id.len().min(7)]
    }

    pub(crate) fn parents(&self) -> &[String] {
        &self.parents
    }

    pub(crate) fn author(&self) -> &str {
        &self.author
    }

    pub(crate) fn time(&self) -> i64 {
        self.time
    }

    pub(crate) fn subject(&self) -> &str {
        &self.subject
    }

    pub(crate) fn refs(&self) -> &[RefLabel] {
        &self.refs
    }

    pub(crate) fn is_head(&self) -> bool {
        self.is_head
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Repo {
    root: PathBuf,
    git: PathBuf,
    #[cfg(test)]
    home: Option<PathBuf>,
}

impl Repo {
    pub(crate) fn discover(folder: &Path) -> Option<Self> {
        let git = git_executable()?.to_path_buf();
        Self::at(git, folder.to_path_buf()).discover_root()
    }

    fn at(git: PathBuf, root: PathBuf) -> Self {
        Self {
            root,
            git,
            #[cfg(test)]
            home: None,
        }
    }

    fn discover_root(mut self) -> Option<Self> {
        let output = self.run(["rev-parse", "--show-toplevel"], None).ok()?;
        let root = String::from_utf8(output.stdout).ok()?;
        let root = PathBuf::from(root.trim_end_matches(['\n', '\r']));
        self.root = std::fs::canonicalize(&root).unwrap_or(root);
        Some(self)
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn absolute(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    pub(crate) fn status(&self) -> Result<Status> {
        let output = self.run(
            [
                "status",
                "--porcelain=v2",
                "-z",
                "--branch",
                "--untracked-files=all",
            ],
            None,
        )?;
        let mut status = parse_status(&String::from_utf8_lossy(&output.stdout));
        status.has_remote = status.upstream.is_some() || {
            let remotes = self.run(["remote"], None)?;
            !remotes.stdout.trim_ascii().is_empty()
        };
        Ok(status)
    }

    pub(crate) fn stage<'a>(&self, changes: impl IntoIterator<Item = &'a Change>) -> Result<()> {
        let paths = pathspec_input(changes);
        self.run(
            [
                "add",
                "--all",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            Some(&paths),
        )
        .map(drop)
    }

    pub(crate) fn unstage<'a>(&self, changes: impl IntoIterator<Item = &'a Change>) -> Result<()> {
        let paths = pathspec_input(changes);
        let output = self.output(
            [
                "reset",
                "--quiet",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            Some(&paths),
        )?;
        // EXTERNAL(git): git reset --quiet exits 1 with empty stderr when unstaged worktree changes remain.
        match output.status.code() {
            Some(0) => Ok(()),
            Some(1) if output.stderr.trim_ascii().is_empty() => Ok(()),
            _ => Err(failure(&output)),
        }
    }

    pub(crate) fn commit(&self, message: &str) -> Result<()> {
        let default_message;
        let message = if message.trim().is_empty() {
            default_message = self.default_commit_message()?;
            &default_message
        } else {
            message
        };
        let mut command = self.command(["commit", "--quiet", "--file=-"]);
        detach_from_terminal(&mut command);
        self.finish(command, Some(message.as_bytes())).map(drop)
    }

    fn default_commit_message(&self) -> Result<String> {
        let output = self.run(["diff", "--cached", "--name-only", "-z"], None)?;
        let mut paths = output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty());
        let Some(first) = paths.next() else {
            return Err(GitError::new("Nothing staged"));
        };
        match paths.count() {
            0 => {
                let path = String::from_utf8_lossy(first);
                let name = path.rsplit('/').next().unwrap_or(&path);
                Ok(format!("Update {}", name.replace(char::is_control, " ")))
            }
            remaining => Ok(format!("Update {} files", remaining + 1)),
        }
    }

    pub(crate) fn push(&self, status: &Status) -> Result<String> {
        if let Some(upstream) = &status.upstream {
            self.run_push(["push", "--quiet"])?;
            let remote = upstream
                .split_once('/')
                .map_or(upstream.as_str(), |(remote, _)| remote);
            return Ok(remote.to_string());
        }
        let output = self.run(["remote"], None)?;
        let remotes = String::from_utf8_lossy(&output.stdout);
        let remotes: Vec<&str> = remotes.lines().filter(|line| !line.is_empty()).collect();
        let remote = match remotes.as_slice() {
            [] => {
                return Err(GitError::new(
                    "This repository has no remote to push to. Add one with \
                     “git remote add” in Terminal, then push again.",
                ));
            }
            [only] => *only,
            several if several.contains(&"origin") => "origin",
            _ => {
                return Err(GitError::new(
                    "This branch has no upstream and the repository has several remotes. \
                     Push it once with “git push -u” in Terminal to choose one.",
                ));
            }
        };
        self.run_push(["push", "--quiet", "--set-upstream", remote, "HEAD"])?;
        Ok(remote.to_string())
    }

    fn run_push<'a>(&self, args: impl IntoIterator<Item = &'a str>) -> Result<()> {
        let mut command = self.command(args);
        detach_from_terminal(&mut command);
        command
            .env("GIT_HTTP_LOW_SPEED_LIMIT", HTTP_LOW_SPEED_LIMIT_BPS)
            .env("GIT_HTTP_LOW_SPEED_TIME", HTTP_LOW_SPEED_TIMEOUT_SECS);
        self.finish(command, None).map(drop)
    }

    pub(crate) fn diff(&self, change: &Change, has_commits: bool) -> Result<String> {
        let patch = if change.tracked && has_commits {
            let mut args = vec![
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--find-renames",
                FULL_CONTEXT,
                "HEAD",
                "--",
            ];
            args.extend(change.pathspecs());
            self.read_capped(args, |code| code == Some(0))?
        } else {
            // EXTERNAL(git): git diff --no-index exits 1 whenever the compared files differ.
            self.read_capped(
                [
                    "diff",
                    "--no-index",
                    "--no-color",
                    "--no-ext-diff",
                    FULL_CONTEXT,
                    "--",
                    "/dev/null",
                    change.path.as_str(),
                ],
                |code| code == Some(1),
            )?
        };
        patch.ok_or_else(|| GitError::new("This change is too large to show."))
    }

    pub(crate) fn log(&self, limit: usize) -> Result<Vec<CommitInfo>> {
        let limit = format!("--max-count={limit}");
        let output = self.run(
            [
                "log",
                "--topo-order",
                "--decorate=full",
                "--format=%H%x1f%P%x1f%an%x1f%at%x1f%s%x1f%D%x1e",
                limit.as_str(),
                "HEAD",
                "--branches",
                "--remotes",
            ],
            None,
        );
        match output {
            Ok(output) => Ok(parse_log(&String::from_utf8_lossy(&output.stdout))),
            // EXTERNAL(git): git log HEAD exits non-zero on an unborn branch with no commits.
            Err(_)
                if self
                    .run(["rev-parse", "--verify", "--quiet", "HEAD"], None)
                    .is_err() =>
            {
                Ok(Vec::new())
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn show(&self, id: &str) -> Result<String> {
        self.read_capped(
            [
                "show",
                "--format=",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--find-renames",
                "--diff-merges=first-parent",
                id,
            ],
            |code| code == Some(0),
        )?
        .ok_or_else(|| GitError::new("This commit is too large to show."))
    }

    fn command<I, S>(&self, args: I) -> Command
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = Command::new(&self.git);
        // EXTERNAL(git): disable octal path escaping, interactive terminal prompts, optional index locks, and glob pathspec expansion.
        command
            .current_dir(&self.root)
            .args(["-c", "core.quotePath=false"])
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(test)]
        if let Some(home) = &self.home {
            command
                .env("HOME", home)
                .env("XDG_CONFIG_HOME", home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
                .env("GIT_AUTHOR_NAME", "Moonlit Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Moonlit Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com");
        }
        command
    }

    fn output<I, S>(&self, args: I, input: Option<&[u8]>) -> Result<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.spawn_output(self.command(args), input)
    }

    fn spawn_output(&self, mut command: Command, input: Option<&[u8]>) -> Result<Output> {
        command.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        let mut child = command.spawn().map_err(could_not_run)?;
        // EXTERNAL(posix): write stdin from a separate thread so pipe backpressure or early child exit cannot deadlock or mask Git's stderr.
        let writer = input.zip(child.stdin.take()).map(|(input, mut stdin)| {
            let input = input.to_vec();
            std::thread::spawn(move || {
                stdin.write_all(&input).ok();
            })
        });
        let output = child.wait_with_output().map_err(could_not_run)?;
        if let Some(writer) = writer {
            writer.join().ok();
        }
        Ok(output)
    }

    fn run<I, S>(&self, args: I, input: Option<&[u8]>) -> Result<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.finish(self.command(args), input)
    }

    fn finish(&self, command: Command, input: Option<&[u8]>) -> Result<Output> {
        let output = self.spawn_output(command, input)?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(failure(&output))
        }
    }

    fn read_capped<I, S>(
        &self,
        args: I,
        succeeded: impl Fn(Option<i32>) -> bool,
    ) -> Result<Option<String>>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = self.command(args);
        command.stdin(Stdio::null());
        let mut child = command.spawn().map_err(could_not_run)?;
        let stderr = child.stderr.take();
        let stderr = std::thread::spawn(move || {
            let mut text = Vec::new();
            if let Some(mut stderr) = stderr {
                stderr.read_to_end(&mut text).ok();
            }
            text
        });
        let mut stdout = Vec::new();
        if let Some(out) = child.stdout.take() {
            out.take(MAX_PATCH_BYTES as u64 + 1)
                .read_to_end(&mut stdout)
                .map_err(could_not_run)?;
        }
        if stdout.len() > MAX_PATCH_BYTES {
            child.kill().ok();
            child.wait().ok();
            stderr.join().ok();
            return Ok(None);
        }
        let status = child.wait().map_err(could_not_run)?;
        let output = Output {
            status,
            stdout,
            stderr: stderr.join().unwrap_or_default(),
        };
        if succeeded(output.status.code()) {
            Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned()))
        } else {
            Err(failure(&output))
        }
    }
}

fn could_not_run(error: std::io::Error) -> GitError {
    GitError::new(format!("Couldn’t run Git. {error}."))
}

fn pathspec_input<'a>(changes: impl IntoIterator<Item = &'a Change>) -> Vec<u8> {
    let mut input = Vec::new();
    for path in changes.into_iter().flat_map(Change::pathspecs) {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    input
}

// EXTERNAL(posix): setsid detaches the child from any controlling terminal so SSH/GPG passphrase prompts fail instead of blocking.
fn detach_from_terminal(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        unsafe extern "C" {
            fn setsid() -> i32;
        }
        // SAFETY: runs in the forked child before exec, and `setsid` is
        // async-signal-safe and touches no memory.
        unsafe {
            command.pre_exec(|| {
                setsid();
                Ok(())
            });
        }
    }
    #[cfg(not(unix))]
    let _ = command;
}

fn failure(output: &Output) -> GitError {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let text = if stderr.trim().is_empty() {
        &stdout
    } else {
        &stderr
    };
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("hint:"))
        .map(|line| {
            ["error: ", "fatal: ", "remote: ", "! "]
                .iter()
                .fold(line, |line, prefix| {
                    line.strip_prefix(prefix).unwrap_or(line)
                })
        })
        .take(3)
        .collect();
    GitError::new(lines.join(" "))
}

// EXTERNAL(macos): GUI apps launched from Finder get a minimal PATH, and /usr/bin/git is a stub
// that triggers a Command Line Tools install dialog unless developer tools are installed.
fn git_executable() -> Option<&'static Path> {
    static GIT: OnceLock<Option<PathBuf>> = OnceLock::new();
    GIT.get_or_init(|| {
        let from_path = std::env::var_os("PATH")
            .map(|path| {
                std::env::split_paths(&path)
                    .map(|dir| dir.join("git"))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let known = [
            "/opt/homebrew/bin/git",
            "/usr/local/bin/git",
            "/usr/bin/git",
        ]
        .into_iter()
        .map(PathBuf::from);
        from_path
            .into_iter()
            .chain(known)
            .find(|path| path.is_file() && (!is_macos_stub(path) || developer_tools_installed()))
    })
    .as_deref()
}

fn is_macos_stub(path: &Path) -> bool {
    cfg!(target_os = "macos") && path == Path::new("/usr/bin/git")
}

fn developer_tools_installed() -> bool {
    Command::new("/usr/bin/xcode-select")
        .arg("--print-path")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn parse_status(output: &str) -> Status {
    let mut status = Status {
        has_commits: true,
        ..Status::default()
    };
    let mut records = output.split('\0');
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix("# ") {
            let (key, value) = header.split_once(' ').unwrap_or((header, ""));
            match key {
                "branch.oid" => status.has_commits = value != "(initial)",
                "branch.head" if value != "(detached)" => status.branch = Some(value.into()),
                "branch.upstream" => status.upstream = Some(value.into()),
                "branch.ab" => {
                    let mut counts = value
                        .split(' ')
                        .map(|count| count.trim_start_matches(['+', '-']).parse().unwrap_or(0));
                    status.ahead = counts.next().unwrap_or(0);
                    status.behind = counts.next().unwrap_or(0);
                }
                _ => {}
            }
            continue;
        }
        let (kind, rest) = record.split_at_checked(2).unwrap_or((record, ""));
        let xy = rest.get(..2).unwrap_or("..");
        // EXTERNAL(git): porcelain v2 -z entry layouts place the path at fixed space-separated field offsets.
        let change = match kind {
            "1 " => rest
                .splitn(ORDINARY_PATH_FIELD + 1, ' ')
                .nth(ORDINARY_PATH_FIELD)
                .map(|path| tracked_change(xy, path, None)),
            "2 " => {
                let original = records.next().map(String::from);
                rest.splitn(RENAMED_PATH_FIELD + 1, ' ')
                    .nth(RENAMED_PATH_FIELD)
                    .map(|path| tracked_change(xy, path, original))
            }
            "u " => rest
                .splitn(UNMERGED_PATH_FIELD + 1, ' ')
                .nth(UNMERGED_PATH_FIELD)
                .map(|path| Change {
                    path: path.into(),
                    original: None,
                    kind: ChangeKind::Conflicted,
                    staged: Staged::No,
                    tracked: true,
                }),
            "? " => Some(Change {
                path: rest.into(),
                original: None,
                kind: ChangeKind::New,
                staged: Staged::No,
                tracked: false,
            }),
            _ => None,
        };
        status.changes.extend(change);
    }
    status.changes.sort_by(|a, b| a.path.cmp(&b.path));
    status
}

fn tracked_change(xy: &str, path: &str, original: Option<String>) -> Change {
    let mut letters = xy.chars();
    let index = letters.next().unwrap_or('.');
    let worktree = letters.next().unwrap_or('.');
    let kind = match (index, worktree) {
        ('R' | 'C', _) => ChangeKind::Renamed,
        ('A', _) => ChangeKind::New,
        ('D', _) | (_, 'D') => ChangeKind::Deleted,
        _ => ChangeKind::Edited,
    };
    let staged = match (index != '.', worktree != '.') {
        (true, true) => Staged::Partly,
        (true, false) => Staged::Yes,
        _ => Staged::No,
    };
    Change {
        path: path.into(),
        original,
        kind,
        staged,
        tracked: true,
    }
}

struct ParsedDecorations {
    refs: Vec<RefLabel>,
    is_head: bool,
}

fn parse_log(output: &str) -> Vec<CommitInfo> {
    output
        .split(LOG_RECORD_SEP)
        .map(|record| record.trim_start_matches('\n'))
        .filter(|record| !record.is_empty())
        .filter_map(|record| {
            let mut fields = record.split(LOG_FIELD_SEP);
            let id = fields.next()?.to_string();
            let parents = fields
                .next()?
                .split(' ')
                .filter(|parent| !parent.is_empty())
                .map(String::from)
                .collect();
            let author = fields.next()?.to_string();
            let time = fields.next()?.parse().unwrap_or(0);
            let subject = fields.next()?.to_string();
            let decorations = parse_decorations(fields.next().unwrap_or(""));
            Some(CommitInfo {
                id,
                parents,
                author,
                time,
                subject,
                refs: decorations.refs,
                is_head: decorations.is_head,
            })
        })
        .collect()
}

fn parse_decorations(decorations: &str) -> ParsedDecorations {
    let mut is_head = false;
    let mut refs = Vec::new();
    for decoration in decorations.split(", ").filter(|d| !d.is_empty()) {
        let (current, name) = match decoration.strip_prefix("HEAD -> ") {
            Some(name) => (true, name),
            None => (false, decoration),
        };
        is_head |= current || name == "HEAD";
        if let Some(branch) = name.strip_prefix("refs/heads/") {
            refs.push(RefLabel::Branch {
                name: branch.into(),
                current,
            });
        } else if let Some(tag) = name.strip_prefix("tag: refs/tags/") {
            refs.push(RefLabel::Tag(tag.into()));
        } else if let Some(remote) = name.strip_prefix("refs/remotes/")
            && !remote.ends_with("/HEAD")
        {
            refs.push(RefLabel::Remote(remote.into()));
        }
    }
    refs.sort_by_key(|label| match label {
        RefLabel::Branch { current: true, .. } => 0,
        RefLabel::Branch { .. } => 1,
        RefLabel::Remote(_) => 2,
        RefLabel::Tag(_) => 3,
    });
    ParsedDecorations { refs, is_head }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parses_branch_and_changes() {
        let output = "# branch.oid 1234\0# branch.head main\0# branch.upstream origin/main\0\
                      # branch.ab +2 -1\0\
                      1 MM N... 100644 100644 100644 aaa bbb notes/a b.md\0\
                      2 R. N... 100644 100644 100644 aaa aaa R100 new.md\0old.md\0\
                      1 .D N... 100644 100644 000000 aaa aaa gone.md\0\
                      1 A. N... 000000 100644 100644 000 aaa added.md\0\
                      u UU N... 100644 100644 100644 100644 a b c fight.md\0\
                      ? draft.md\0";
        let status = parse_status(output);
        assert_eq!(status.branch(), Some("main"));
        assert_eq!(status.upstream(), Some("origin/main"));
        assert_eq!((status.ahead(), status.behind()), (2, 1));
        assert!(status.has_commits());
        let summary: Vec<_> = status
            .changes()
            .iter()
            .map(|change| (change.path(), change.kind(), change.staged()))
            .collect();
        assert_eq!(
            summary,
            [
                ("added.md", ChangeKind::New, Staged::Yes),
                ("draft.md", ChangeKind::New, Staged::No),
                ("fight.md", ChangeKind::Conflicted, Staged::No),
                ("gone.md", ChangeKind::Deleted, Staged::No),
                ("new.md", ChangeKind::Renamed, Staged::Yes),
                ("notes/a b.md", ChangeKind::Edited, Staged::Partly),
            ]
        );
        assert_eq!(status.change("new.md").unwrap().original(), Some("old.md"));
        assert!(!status.change("draft.md").unwrap().tracked);
    }

    #[test]
    fn parses_a_repository_before_its_first_commit() {
        let status = parse_status("# branch.oid (initial)\0# branch.head main\0? a.md\0");
        assert!(!status.has_commits());
        assert!(!status.can_push());
        assert_eq!(status.changes().len(), 1);
    }

    #[test]
    fn parses_a_detached_head() {
        let status = parse_status("# branch.oid 1234\0# branch.head (detached)\0");
        assert_eq!(status.branch(), None);
        assert!(!status.can_push());
    }

    #[test]
    fn parses_the_log_with_its_labels() {
        let output = "aaa\x1fbbb ccc\x1fAda\x1f1700000000\x1fMerge storm\x1f\
                      HEAD -> refs/heads/main, refs/remotes/origin/main, \
                      refs/remotes/origin/HEAD, tag: refs/tags/v1, refs/heads/feature/storm, \
                      refs/stash\x1e\n\
                      bbb\x1f\x1fAda\x1f1690000000\x1fStart\x1f\x1e\n";
        let commits = parse_log(output);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].parents(), ["bbb", "ccc"]);
        assert!(commits[0].is_head());
        assert_eq!(
            commits[0].refs(),
            [
                RefLabel::Branch {
                    name: "main".into(),
                    current: true
                },
                RefLabel::Branch {
                    name: "feature/storm".into(),
                    current: false
                },
                RefLabel::Remote("origin/main".into()),
                RefLabel::Tag("v1".into()),
            ]
        );
        assert!(commits[1].parents().is_empty());
        assert_eq!(commits[1].time(), 1690000000);
        assert!(!commits[1].is_head());
    }

    #[test]
    fn strips_git_prefixes_from_failures() {
        use std::os::unix::process::ExitStatusExt as _;
        let output = Output {
            status: std::process::ExitStatus::from_raw(1 << 8),
            stdout: Vec::new(),
            stderr: b"error: failed to push some refs to 'origin'\n\
                      hint: Updates were rejected because the remote contains work\n"
                .to_vec(),
        };
        assert_eq!(
            failure(&output).to_string(),
            "failed to push some refs to 'origin'"
        );
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        repo: Repo,
    }

    impl Fixture {
        fn new() -> Option<Self> {
            let git = git_executable()?.to_path_buf();
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            let root = dir.path().join("notes");
            fs::create_dir_all(&home).unwrap();
            fs::create_dir_all(&root).unwrap();
            let repo = Repo {
                home: Some(home),
                ..Repo::at(git, root)
            };
            repo.run(["init", "--quiet", "--initial-branch=main"], None)
                .unwrap();
            Some(Self { _dir: dir, repo })
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.repo.root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn status(&self) -> Status {
            self.repo.status().unwrap()
        }
    }

    #[test]
    fn blank_messages_summarize_only_staged_files() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let repo = &fixture.repo;
        fixture.write("docs/notes.md", "one");
        fixture.write("other.md", "two");
        let status = fixture.status();
        repo.stage([status.change("docs/notes.md").unwrap()])
            .unwrap();
        repo.commit("  \n").unwrap();
        assert_eq!(repo.log(1).unwrap()[0].subject(), "Update notes.md");

        fixture.write("docs/notes.md", "three");
        repo.stage(fixture.status().changes()).unwrap();
        repo.commit("").unwrap();
        assert_eq!(repo.log(1).unwrap()[0].subject(), "Update 2 files");
        assert!(repo.commit("").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn generated_subject_replaces_control_characters_in_filenames() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let repo = &fixture.repo;
        fixture.write("a\x1eb\x1fc\nd.md", "one");
        repo.stage(fixture.status().changes()).unwrap();
        repo.commit("").unwrap();
        assert_eq!(repo.log(1).unwrap()[0].subject(), "Update a b c d.md");
    }

    #[test]
    fn stages_commits_and_unstages() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let repo = &fixture.repo;
        fixture.write("a.md", "one\n");
        fixture.write("ideas/b.md", "two\n");

        let status = fixture.status();
        assert!(!status.has_commits());
        let a = status.change("a.md").unwrap().clone();
        repo.stage([&a]).unwrap();
        assert_eq!(
            fixture.status().change("a.md").unwrap().staged(),
            Staged::Yes
        );

        repo.unstage([&a]).unwrap();
        assert_eq!(
            fixture.status().change("a.md").unwrap().staged(),
            Staged::No
        );

        repo.stage([&a]).unwrap();
        repo.commit("Add a\n\n# Heading lines stay\n").unwrap();
        let status = fixture.status();
        assert!(status.has_commits());
        assert_eq!(status.changes().len(), 1);
        assert_eq!(status.changes()[0].path(), "ideas/b.md");
        let log = repo.run(["log", "--format=%B"], None).unwrap();
        assert!(String::from_utf8_lossy(&log.stdout).contains("# Heading lines stay"));

        fixture.write("a.md", "one\nmore\n");
        let a = fixture.status().change("a.md").unwrap().clone();
        assert_eq!(a.kind(), ChangeKind::Edited);
        repo.stage([&a]).unwrap();
        fixture.write("a.md", "one\nmore\nagain\n");
        assert_eq!(
            fixture.status().change("a.md").unwrap().staged(),
            Staged::Partly
        );
    }

    #[test]
    fn diffs_against_the_last_commit() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let repo = &fixture.repo;
        fixture.write("a.md", "keep\nold words here\n");
        let a = fixture.status().change("a.md").unwrap().clone();
        let patch = repo.diff(&a, false).unwrap();
        assert!(patch.contains("+old words here"));

        repo.stage([&a]).unwrap();
        repo.commit("Add a").unwrap();
        fixture.write("a.md", "keep\nnew words here\n");
        fixture.write("new note.md", "fresh\n");
        let status = fixture.status();

        let patch = repo.diff(status.change("a.md").unwrap(), true).unwrap();
        assert!(patch.contains("-old words here"));
        assert!(patch.contains("+new words here"));
        assert!(patch.contains(" keep"));

        let patch = repo
            .diff(status.change("new note.md").unwrap(), true)
            .unwrap();
        assert!(patch.contains("+fresh"));
    }

    #[test]
    fn diffs_a_staged_rename() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let repo = &fixture.repo;
        fixture.write("old.md", "text\n");
        repo.stage(fixture.status().changes()).unwrap();
        repo.commit("Add").unwrap();
        repo.run(["mv", "old.md", "new.md"], None).unwrap();
        let status = fixture.status();
        let change = status.change("new.md").unwrap();
        assert_eq!(change.kind(), ChangeKind::Renamed);
        assert!(
            repo.diff(change, true)
                .unwrap()
                .contains("rename from old.md")
        );

        repo.unstage([change]).unwrap();
        let kinds: Vec<_> = fixture
            .status()
            .changes()
            .iter()
            .map(|change| (change.path().to_string(), change.kind()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("new.md".into(), ChangeKind::New),
                ("old.md".into(), ChangeKind::Deleted)
            ]
        );
    }

    #[test]
    fn pushes_and_tracks_a_new_branch() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let repo = &fixture.repo;
        let remote = fixture.repo.root.parent().unwrap().join("remote.git");
        repo.run(
            [
                "init".as_ref(),
                "--quiet".as_ref(),
                "--bare".as_ref(),
                remote.as_os_str(),
            ],
            None,
        )
        .unwrap();

        fixture.write("a.md", "one\n");
        repo.stage(fixture.status().changes()).unwrap();
        repo.commit("Add a").unwrap();
        let status = fixture.status();
        assert!(!status.can_push(), "no remote to push to");
        assert!(
            repo.push(&status)
                .unwrap_err()
                .to_string()
                .contains("no remote")
        );

        repo.run(
            [
                "remote".as_ref(),
                "add".as_ref(),
                "origin".as_ref(),
                remote.as_os_str(),
            ],
            None,
        )
        .unwrap();
        let status = fixture.status();
        assert!(status.can_push());
        repo.push(&status).unwrap();
        let status = fixture.status();
        assert_eq!(status.upstream(), Some("origin/main"));
        assert_eq!(status.ahead(), 0);
        assert!(!status.can_push());

        fixture.write("a.md", "two\n");
        repo.stage(fixture.status().changes()).unwrap();
        repo.commit("Edit a").unwrap();
        let status = fixture.status();
        assert_eq!(status.ahead(), 1);
        repo.push(&status).unwrap();
        assert_eq!(fixture.status().ahead(), 0);
    }

    #[test]
    fn finds_the_repository_from_a_subfolder() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        fixture.write("deep/inside/a.md", "x\n");
        let within = |folder: PathBuf| {
            Repo {
                root: folder,
                ..fixture.repo.clone()
            }
            .discover_root()
        };
        let found = within(fixture.repo.root.join("deep/inside")).unwrap();
        assert_eq!(
            fs::canonicalize(found.root()).unwrap(),
            fs::canonicalize(fixture.repo.root()).unwrap()
        );
        let outside = tempfile::tempdir().unwrap();
        assert!(within(outside.path().to_path_buf()).is_none());
    }

    #[test]
    fn reads_history_and_shows_a_commit() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let repo = &fixture.repo;
        fixture.write("a.md", "one\n");
        repo.stage(fixture.status().changes()).unwrap();
        repo.commit("First").unwrap();
        repo.run(["switch", "--quiet", "--create", "side"], None)
            .unwrap();
        fixture.write("b.md", "side\n");
        repo.stage(fixture.status().changes()).unwrap();
        repo.commit("On the side").unwrap();
        repo.run(["switch", "--quiet", "main"], None).unwrap();
        fixture.write("a.md", "two\n");
        repo.stage(fixture.status().changes()).unwrap();
        repo.commit("Second").unwrap();
        repo.run(["merge", "--quiet", "--no-edit", "side"], None)
            .unwrap();

        let commits = repo.log(100).unwrap();
        let subjects: Vec<_> = commits.iter().map(CommitInfo::subject).collect();
        assert_eq!(subjects.len(), 4);
        assert!(subjects[0].starts_with("Merge branch"));
        assert_eq!(commits[0].parents().len(), 2);
        assert!(commits[0].is_head());

        let patch = repo.show(commits[0].id()).unwrap();
        assert!(patch.contains("+side"));
        let first = commits.last().unwrap();
        assert!(repo.show(first.id()).unwrap().contains("+one"));
    }

    #[test]
    fn stages_names_that_look_like_patterns_as_names() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let repo = &fixture.repo;
        fixture.write("a[1].md", "bracket\n");
        fixture.write("a1.md", "plain\n");
        let status = fixture.status();
        repo.stage([status.change("a[1].md").unwrap()]).unwrap();
        let status = fixture.status();
        assert_eq!(status.change("a[1].md").unwrap().staged(), Staged::Yes);
        assert_eq!(status.change("a1.md").unwrap().staged(), Staged::No);
        assert!(
            repo.diff(status.change("a[1].md").unwrap(), false)
                .unwrap()
                .contains("+bracket")
        );
    }

    #[test]
    fn stops_reading_a_patch_past_the_limit() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        let line = "x".repeat(99) + "\n";
        fixture.write("huge.md", &line.repeat(MAX_PATCH_BYTES / 100 + 10));
        let status = fixture.status();
        let error = fixture
            .repo
            .diff(status.change("huge.md").unwrap(), false)
            .unwrap_err();
        assert!(error.to_string().contains("too large"));
    }

    #[test]
    fn reads_no_history_before_the_first_commit() {
        let Some(fixture) = Fixture::new() else {
            return;
        };
        fixture.write("a.md", "one\n");
        assert_eq!(fixture.repo.log(10).unwrap(), Vec::new());
    }
}
