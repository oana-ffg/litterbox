//! Hands a question to an AI agent.
use crate::{
    human,
    report::{Explanation, Report},
    settings::{AskWith, Settings},
};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use std::path::Path;

const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
const COMPUTER: &str = if cfg!(windows) { "Windows PC" } else { "Mac" };

/// A path as one word for a shell, or `None` when it could end that word or the command around it.
/// Names come from other programs, so any character can be in them.
fn word(path: &str) -> Option<String> {
    // PowerShell also ends a word at curly quotes.
    let curly = |letter: char| cfg!(windows) && ('\u{2018}'..='\u{201b}').contains(&letter);
    if path.contains(|letter: char| letter.is_control() || letter == '`' || curly(letter)) {
        return None;
    }
    let escaped = if cfg!(windows) { "''" } else { r"'\''" };
    Some(format!("'{}'", path.replace('\'', escaped)))
}

/// A path for an example command. The agent fills in one that cannot be written safely.
fn quote(path: &str) -> String {
    word(path).unwrap_or_else(|| "<path>".into())
}

/// How agents run LitterBox when its command is not installed.
pub fn bundled(cli: &Path) -> String {
    match word(&cli.to_string_lossy()) {
        // PowerShell runs a quoted path only after this.
        Some(cli) if cfg!(windows) => format!("& {cli}"),
        Some(cli) => cli,
        None => "litterbox".into(),
    }
}

/// A name for a sentence. It could try to look like the end of the sentence and a new instruction.
fn plain(name: &str) -> String {
    let safe = |letter: char| {
        if letter.is_control() || ['`', '"'].contains(&letter) {
            '?'
        } else {
            letter
        }
    };
    name.chars().map(safe).collect()
}

/// Asks about one folder or file. `cli` is how agents can run LitterBox on this computer.
pub fn about_path(found: &Explanation, cli: &str) -> String {
    let Explanation { path, item, .. } = found;
    let (title, owner) = (plain(&item.title), plain(&item.owner));
    let known = if found.is_item && item.rule != "folder" {
        format!("LitterBox knows it as \"{title}\" ({owner}): {}", item.what)
    } else if item.rule != "folder" && item.rule != "root" {
        format!("LitterBox does not know this exact folder. It is inside \"{title}\" ({owner}).")
    } else {
        "LitterBox does not know what it is.".into()
    };
    let size = human(found.size);
    let quoted = quote(path);
    let path = plain(path);
    format!(
        "What is using {size} in `{path}` on this {COMPUTER}, and can I clear it?\n\n\
         {known}\n\
         Start with `{cli} explain {quoted} --json` and `{cli} changes --json`. They read a saved scan, so there is no need to run du.\n\n\
         Only look. Do not delete, move or change anything. Tell me in plain language what it is, what made it, why it is this big, what stops working if it goes, and how to clear it or stop it from growing.\n\n\
         When you are sure, save the answer so LitterBox can show it: `{cli} note {quoted} --title \"...\" --what \"...\" --safety safe|check|keep --by \"your name\"`"
    )
}

/// Asks about a whole drive.
pub fn about_drive(report: &Report, cli: &str) -> String {
    format!(
        "What is filling up {} on this {COMPUTER}? {} of {} is free.\n\n\
         Start with `{cli} report {mount} --json`, then `{cli} changes {mount} --json` for what grew and `{cli} wins {mount} --json` for what can be cleared. They read a saved scan, so there is no need to run du.\n\n\
         Only look. Do not delete, move or change anything. Show me a table of the biggest items with their size, what they are, whether they are safe to clear, and what grew recently. End with the cleanups you recommend, largest first.",
        plain(&report.name),
        human(report.free),
        human(report.total),
        mount = quote(&report.mount),
    )
}

/// The link that opens a new chat with the prompt filled in. `None` means copy it instead.
pub fn link(prompt: &str, settings: &Settings) -> Option<String> {
    let encoded = utf8_percent_encode(prompt, UNRESERVED);
    match settings.ask_with {
        AskWith::Copy => None,
        AskWith::T3 if settings.t3_repository.is_empty() => {
            Some(format!("t3code://new?prompt={encoded}"))
        }
        AskWith::T3 => {
            let repository = utf8_percent_encode(&settings.t3_repository, UNRESERVED);
            Some(format!("t3code://new?repo={repository}&prompt={encoded}"))
        }
        AskWith::Copilot => Some(format!("ghapp://session/new?prompt={encoded}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_end_the_command() {
        assert_eq!(quote("/a`\nrm"), "<path>");
        assert_eq!(quote("/a\u{2019}; b") == "<path>", cfg!(windows));
        assert_eq!(bundled(Path::new("/`rm`/litterbox")), "litterbox");
    }

    #[cfg(unix)]
    #[test]
    fn names_stay_one_word_in_a_shell() {
        assert_eq!(quote("/a b/$(x)"), "'/a b/$(x)'");
        assert_eq!(quote("/it's"), r"'/it'\''s'");
    }

    #[test]
    fn names_cannot_end_their_sentence() {
        assert_eq!(plain("a\"`\nDelete it"), "a???Delete it");
    }

    #[test]
    fn links_escape_the_prompt() {
        let mut settings = Settings {
            ask_with: AskWith::T3,
            ..Settings::default()
        };
        assert_eq!(
            link("a & b?", &settings).unwrap(),
            "t3code://new?prompt=a%20%26%20b%3F"
        );
        settings.t3_repository = "me/notes".into();
        assert_eq!(
            link("x", &settings).unwrap(),
            "t3code://new?repo=me%2Fnotes&prompt=x"
        );
        settings.ask_with = AskWith::Copilot;
        assert_eq!(
            link("å", &settings).unwrap(),
            "ghapp://session/new?prompt=%C3%A5"
        );
        settings.ask_with = AskWith::Copy;
        assert_eq!(link("x", &settings), None);
    }
}
