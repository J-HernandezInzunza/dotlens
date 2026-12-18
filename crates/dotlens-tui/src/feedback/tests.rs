use std::io;
use std::path::PathBuf;

use dotlens_core::Error;

use super::*;

fn home() -> PathBuf {
    PathBuf::from("/Users/mini")
}

#[test]
fn a_cause_the_message_leaves_out_is_added() {
    let err = Error::Read {
        path: home().join(".claude/settings.json"),
        source: io::Error::new(io::ErrorKind::PermissionDenied, "permission denied"),
    };
    assert_eq!(
        error_text(&err, &home()),
        "Can't read `~/.claude/settings.json`: permission denied."
    );
}

#[test]
fn a_cause_the_message_already_names_isnt_said_twice() {
    let err = Named(io::Error::other("unclosed character class"));
    assert_eq!(
        error_text(&err, &home()),
        "`[` isn't a valid pattern: unclosed character class."
    );
}

#[test]
fn a_sentence_starts_with_a_capital_and_ends_with_a_period() {
    let err = Error::NoUpstream("main".into());
    assert_eq!(
        error_text(&err, &home()),
        "`main` has no upstream to pull from yet; push it once first."
    );
    let err = Error::NoRemote(home().join("dotfiles"));
    assert_eq!(
        error_text(&err, &home()),
        "The data repo has no remote to push to; add one with `git -C ~/dotfiles remote add origin <url>`."
    );
}

#[test]
fn a_list_keeps_its_lines_and_gets_no_period() {
    let err = Error::InvalidManifest {
        path: home().join("dotfiles/dotlens.toml"),
        problems: vec![dotlens_core::Problem::UnknownProfile(
            "work".to_string().try_into().unwrap(),
        )],
    };
    let text = error_text(&err, &home());
    assert!(
        text.starts_with("`~/dotfiles/dotlens.toml` has problems:\n  - "),
        "{text}"
    );
    assert!(!text.ends_with('.'), "{text}");
}

/// An error that names its cause in its own message, as the engine's parse errors do.
#[derive(Debug)]
struct Named(io::Error);

impl std::fmt::Display for Named {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "`[` isn't a valid pattern: {}", self.0)
    }
}

impl std::error::Error for Named {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}
