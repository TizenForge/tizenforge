//! Command lines that tizenforge prints for the user.

use crate::session::quote;

/// The end of an error of a command that found no root access.
pub const GET_ROOT: &str = "Set up root with:\n  tizenforge setup";

/// The present command with more arguments directly after the name of the command.
pub fn again(more: &[&str]) -> String {
    with_arguments(std::env::args().skip(1), more)
}

fn with_arguments(arguments: impl Iterator<Item = String>, more: &[&str]) -> String {
    let mut words = vec!["tizenforge".to_string()];
    let arguments: Vec<String> = arguments.collect();
    let known = |word: &str| arguments.iter().take_while(|argument| *argument != "--").any(|argument| argument == word);
    let more = more.iter().filter(|word| !known(word)).map(|word| word.to_string());
    let shown = |argument: &String| if argument.starts_with('-') { argument.clone() } else { quote(argument) };
    words.extend(arguments.first().map(shown));
    words.extend(more);
    words.extend(arguments.iter().skip(1).map(shown));
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_flags_come_after_the_command() {
        let line = |words: &[&str], more: &[&str]| with_arguments(words.iter().map(|word| word.to_string()), more);
        assert_eq!(line(&["exec", "ls -l"], &["--root"]), "tizenforge exec --root 'ls -l'");
        assert_eq!(line(&["log", "--dlog", "--", "-v"], &["--root"]), "tizenforge log --root --dlog -- -v");
        assert_eq!(line(&["install", "--root", "a.tpk"], &["--root", "--autostart"]), "tizenforge install --autostart --root a.tpk");
    }
}
