//! Which files are scripts, so a frontend can say so before they're shared: scripts sync as
//! they are to every machine that uses the profile.

use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::Result;
use crate::context::Context;
use crate::paths::HomePath;
use crate::rules::Rules;

/// Extensions of files run by an interpreter or a shell.
const SCRIPT_EXTENSIONS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "py", "rb", "pl", "js", "mjs", "cjs", "ts", "lua", "ps1",
    "command",
];

/// A file is a script when it's executable, starts with `#!`, or has a script's extension.
/// Reads at most two bytes; a link or anything unreadable isn't one.
pub(crate) fn is_script(path: &Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    if metadata.permissions().mode() & 0o111 != 0 {
        return true;
    }
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    if SCRIPT_EXTENSIONS.contains(&extension.to_lowercase().as_str()) {
        return true;
    }
    let mut start = [0u8; 2];
    fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut start))
        .is_ok_and(|()| start == *b"#!")
}

impl Context {
    /// The scripts at or under `path`, leaving out what the built-in lists leave out; links
    /// aren't followed. By path.
    pub fn scripts_in(&self, path: &HomePath) -> Result<Vec<HomePath>> {
        let home = &self.env.home;
        let rules = match self.entry_containing(path) {
            Some(entry) => Rules::for_entry(entry, home, true)?,
            None => Rules::for_home(home)?,
        };
        let left_out = |path: &Path, is_dir: bool| rules.built_in_reason(path, is_dir).is_some();
        let mut scripts: Vec<HomePath> = walkdir::WalkDir::new(path.under(home))
            .follow_links(false)
            .into_iter()
            .filter_entry(|dent| !left_out(dent.path(), dent.file_type().is_dir()))
            .filter_map(|dent| dent.ok())
            .filter(|dent| dent.file_type().is_file() && is_script(dent.path()))
            .filter_map(|dent| {
                let relative = dent.path().strip_prefix(home).ok()?.to_str()?.to_string();
                HomePath::try_from(format!("~/{relative}")).ok()
            })
            .collect();
        scripts.sort_by(|a, b| a.relative().cmp(b.relative()));
        Ok(scripts)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::context::tests::{Fixture, chmod};

    const MANIFEST: &str = "version = 1\n[profiles.base]\n";

    fn home(path: &str) -> HomePath {
        HomePath::try_from(path.to_string()).unwrap()
    }

    #[test]
    fn a_script_is_executable_has_a_shebang_or_a_script_extension() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live("t/run", "echo hi\n")
            .live("t/deploy.sh", "echo hi\n")
            .live("t/tool", "#!/usr/bin/env python3\n")
            .live("t/settings.json", "{}\n")
            .live("t/notes.md", "#! not at the start? it is\n")
            .live("t/empty", "");
        chmod(&f.env.home.join("t/run"), 0o755);
        symlink(f.env.home.join("t/run"), f.env.home.join("t/link")).unwrap();
        let script = |name: &str| is_script(&f.env.home.join("t").join(name));

        assert!(script("run"), "exec bit");
        assert!(script("deploy.sh"), "extension");
        assert!(script("tool"), "shebang");
        assert!(script("notes.md"), "a shebang counts whatever the name");
        assert!(!script("settings.json"));
        assert!(!script("empty"));
        assert!(!script("link"), "links aren't followed");
        assert!(!script("missing"));
    }

    #[test]
    fn scripts_in_a_folder_leave_out_what_the_built_in_lists_do() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live(".claude/skills/deploy/run.sh", "x")
            .live(".claude/skills/deploy/SKILL.md", "x")
            .live(".claude/skills/review/SKILL.md", "x")
            .live(".claude/skills/tool/node_modules/pkg/index.js", "x")
            .live(".claude/skills/tool/main.py", "x");
        let ctx = Context::load(f.env.clone()).unwrap();

        let scripts = ctx.scripts_in(&home("~/.claude/skills")).unwrap();

        assert_eq!(
            scripts,
            [
                home("~/.claude/skills/deploy/run.sh"),
                home("~/.claude/skills/tool/main.py")
            ]
        );
        assert_eq!(
            ctx.scripts_in(&home("~/.claude/skills/deploy/run.sh"))
                .unwrap(),
            [home("~/.claude/skills/deploy/run.sh")]
        );
    }
}
