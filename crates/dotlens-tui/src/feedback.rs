//! Engine errors as the screen says them: the whole chain of causes (why a file couldn't be
//! read, not only that it couldn't), home as `~`, and written as a sentence.

use std::error::Error;
use std::path::Path;

/// `err` and every cause below it, as one or more sentences.
pub(crate) fn error_text(err: &dyn Error, home: &Path) -> String {
    let mut text = err.to_string();
    let mut cause = err.source();
    while let Some(next) = cause {
        let said = next.to_string();
        // Most messages name their cause already ("isn't valid: <why>").
        if !text.contains(&said) {
            text.push_str(": ");
            text.push_str(&said);
        }
        cause = next.source();
    }
    let home = home.display().to_string();
    let text = text
        .replace(&format!("{home}/"), "~/")
        .replace(&format!("`{home}`"), "`~`");
    let mut chars = text.chars();
    let mut text = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text,
    };
    // A list (a manifest's problems) ends with its last item.
    if !text.contains('\n') && !text.ends_with(['.', '?', '!']) {
        text.push('.');
    }
    text
}

#[cfg(test)]
mod tests;
