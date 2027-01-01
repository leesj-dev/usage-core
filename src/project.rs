//! Names the project a message was sent from.

use crate::report::Message;
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};
use tokscale_core::{sessions::decode_claude_project_slug, UnifiedMessage, WorkspaceLabeler};

/// Folders for scratch work, and the ones Codex and Claude make for a chat without a project.
const SCRATCH: [&str; 9] = [
    "/tmp/",
    "/private/tmp/",
    "/var/folders/",
    "/private/var/folders/",
    "~/Documents/Codex/",
    "~/.codex/.chatgpt-projects/",
    "~/Library/Application Support/Claude/",
    "~/.claude/",
    "~/.gemini/",
];
/// Where the Codex app checks out worktrees, as `<id>/<repository>`.
const CODEX_WORKTREES: &str = "~/.codex/worktrees/";

/// Resolves folders to projects, reading the filesystem once per folder.
pub(crate) struct Projects {
    home: PathBuf,
    labeler: WorkspaceLabeler,
    known: HashMap<String, Option<String>>,
}

impl Projects {
    pub(crate) fn new(home: Option<&Path>) -> Self {
        let home = home.map(Path::to_path_buf).or_else(dirs::home_dir);
        Self {
            home: home
                .map(|home| home.canonicalize().unwrap_or(home))
                .unwrap_or_default(),
            labeler: WorkspaceLabeler::default(),
            known: HashMap::new(),
        }
    }

    /// The repository of the folder the message was sent from, or that folder when it is in none.
    /// Paths in the home folder start with `~`, so that two Macs agree on them.
    pub(crate) fn of(&mut self, message: &UnifiedMessage) -> Option<String> {
        let key = message.workspace_key.as_deref()?;
        self.named(key, message.workspace_label.as_deref())
    }

    /// [`Self::of`] for a workspace key and the label its source gives it.
    pub(crate) fn named(&mut self, key: &str, label: Option<&str>) -> Option<String> {
        if let Some(project) = self.known.get(key) {
            return project.clone();
        }
        let project = self.resolve(key, label);
        self.known.insert(key.to_owned(), project.clone());
        project
    }

    fn resolve(&mut self, key: &str, label: Option<&str>) -> Option<String> {
        let root = self.labeler.repo_root(key);
        let path = root
            .or_else(|| self.labeler.path(key))
            .filter(|path| Path::new(path).is_absolute())
            .or_else(|| self.gone(key));
        let Some(path) = path else {
            // Not a folder: some sources only have an id and a name.
            let name = label.unwrap_or(key).trim();
            return (!name.is_empty()).then(|| name.to_owned());
        };
        // The name on disk, since a case-insensitive volume accepts others.
        let path = Path::new(&path)
            .canonicalize()
            .unwrap_or_else(|_| path.into());
        let project = self.short(self.repository(&path).unwrap_or(&path));
        let scratch = SCRATCH.iter().any(|folder| project.starts_with(folder));
        (!scratch).then_some(project)
    }

    /// The path of a folder that is gone, which Claude Code records with every separator as a dash.
    fn gone(&self, slug: &str) -> Option<String> {
        if !slug.starts_with('-') {
            return None;
        }
        let parent = |end: usize| decode_claude_project_slug(&slug[..end]).map(PathBuf::from);
        // Two dashes start a hidden folder, where tools keep the worktrees of a repository.
        let inside = slug.match_indices("--").find_map(|(at, _)| {
            let folder = parent(at)?;
            self.repository(&folder).map(Path::to_path_buf)
        });
        if let Some(repository) = inside {
            return Some(repository.to_string_lossy().into_owned());
        }
        // Otherwise the folder was in the deepest one left that is not a repository itself.
        slug.rmatch_indices('-').find_map(|(at, _)| {
            let folder = parent(at).filter(|folder| self.repository(folder).is_none())?;
            let name = slug[at + 1..].trim_matches('-');
            (!name.is_empty()).then(|| folder.join(name).to_string_lossy().into_owned())
        })
    }

    fn repository<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        path.ancestors()
            // A repository of dotfiles at the home folder does not own everything below it.
            .take_while(|dir| *dir != self.home && dir.parent().is_some())
            .find(|dir| dir.join(".git").exists())
    }

    fn short(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
            Ok(rest) if self.home.is_absolute() => format!("~/{}", rest.display()),
            _ => path.display().to_string(),
        }
    }
}

/// Gives a Codex worktree that is gone to the one project with the name of its folder.
pub(crate) fn merge_worktrees(messages: &mut [Message]) {
    let name = |project: &str| project.rsplit('/').next().unwrap_or_default().to_owned();
    let mut projects = HashMap::<String, BTreeSet<String>>::new();
    for project in messages.iter().filter_map(|m| m.project.as_ref()) {
        if !project.starts_with(CODEX_WORKTREES) {
            let same_name = projects.entry(name(project)).or_default();
            if !same_name.contains(project) {
                same_name.insert(project.clone());
            }
        }
    }
    for project in messages.iter_mut().filter_map(|m| m.project.as_mut()) {
        if project.starts_with(CODEX_WORKTREES) {
            if let Some(same_name) = projects.get(&name(project)).filter(|all| all.len() == 1) {
                project.clone_from(same_name.first().expect("one project"));
            }
        }
    }
}

/// The path in a `file:` URI.
pub(crate) fn file_uri_path(uri: &str) -> Option<String> {
    let text = uri.strip_prefix("file://")?.as_bytes();
    let mut path = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let escaped = (text[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        path.push(escaped.unwrap_or(text[at]));
        at += if escaped.is_some() { 3 } else { 1 };
    }
    String::from_utf8(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokscale_core::TokenBreakdown;

    fn message(key: Option<&str>, label: Option<&str>) -> UnifiedMessage {
        let mut message = UnifiedMessage::new(
            "claude",
            "model",
            "anthropic",
            "session",
            1,
            TokenBreakdown::default(),
            0.0,
        );
        message.workspace_key = key.map(Into::into);
        message.workspace_label = label.map(Into::into);
        message
    }

    #[test]
    fn folders_of_one_repository_are_one_project() {
        let temporary = tempfile::tempdir().unwrap();
        let home = temporary.path().canonicalize().unwrap();
        let repo = home.join("code/app");
        for dir in [
            "packages/web",
            ".claude/worktrees/one",
            ".git/worktrees/two",
        ] {
            std::fs::create_dir_all(repo.join(dir)).unwrap();
        }
        let beside = home.join("code/app-two");
        std::fs::create_dir_all(&beside).unwrap();
        let pointer = format!("gitdir: {}/.git/worktrees/two\n", repo.display());
        std::fs::write(beside.join(".git"), pointer).unwrap();
        std::fs::create_dir_all(home.join(".git")).unwrap();

        let mut projects = Projects::new(Some(&home));
        let mut of = |path: &Path| projects.of(&message(path.to_str(), None));
        for folder in [
            repo.clone(),
            repo.join("packages/web"),
            repo.join("packages/gone"),
            repo.join(".claude/worktrees/one"),
            beside,
        ] {
            assert_eq!(of(&folder).as_deref(), Some("~/code/app"), "{folder:?}");
        }
        assert_eq!(of(&home.join("notes")).as_deref(), Some("~/notes"));
        assert_eq!(of(&home).as_deref(), Some("~"));
        assert_eq!(of(Path::new("/gone/app")).as_deref(), Some("/gone/app"));
        for scratch in ["Documents/Codex/2026-12-01/new-chat", ".claude/x"] {
            assert_eq!(of(&home.join(scratch)), None);
        }
        assert_eq!(of(Path::new("/private/tmp/x")), None);

        // Claude Code's name for a folder that is gone.
        let slug = |path: &str| -> String {
            format!("{}/{path}", home.display())
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect()
        };
        for (path, project) in [
            ("code/app/.worktrees/x-y", "~/code/app"),
            ("code/app-v2", "~/code/app-v2"),
            ("code/gone", "~/code/gone"),
        ] {
            let slug = slug(path);
            let found = projects.of(&message(Some(&slug), Some(&slug)));
            assert_eq!(found.as_deref(), Some(project), "{path}");
        }
    }

    #[test]
    fn a_workspace_without_a_path_keeps_its_name() {
        let mut projects = Projects::new(Some(Path::new("/Users/some.one")));
        let mut of = |key, label| projects.of(&message(key, label));
        assert_eq!(of(None, Some("unused")), None);
        assert_eq!(of(Some("id-1"), Some("Notes")).as_deref(), Some("Notes"));
    }

    #[test]
    fn worktree_names_must_be_unique_across_sources() {
        let message = |project: &str| Message {
            project: Some(project.to_owned()),
            ..Message::default()
        };
        let mut messages = [
            message("~/.codex/worktrees/123/app"),
            message("~/one/app"),
            message("~/two/app"),
            message("~/.codex/worktrees/456/other"),
            message("~/one/other"),
        ];
        merge_worktrees(&mut messages);
        assert_eq!(
            messages[0].project.as_deref(),
            Some("~/.codex/worktrees/123/app")
        );
        assert_eq!(messages[3].project.as_deref(), Some("~/one/other"));
    }

    #[test]
    fn file_uris_are_decoded() {
        let path = |uri| file_uri_path(uri);
        assert_eq!(path("file:///a%20b/%EA%B0%80").as_deref(), Some("/a b/가"));
        assert_eq!(path("file:///100%").as_deref(), Some("/100%"));
        assert_eq!(path("vscode-remote://host/a"), None);
    }
}
