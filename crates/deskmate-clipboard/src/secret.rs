//! The "looks like a secret" rule for copies from browsers.
//!
//! Password-manager *browser extensions* copy through the browser, which doesn't
//! mark the copy as private the way their desktop apps do. Copies from a browser
//! that look like a generated password or token are therefore kept in memory
//! only, never written to disk, and dropped after [`SECRET_LIFETIME`].

use std::collections::HashMap;
use std::time::Duration;

/// How long a "looks like a secret" item stays in the popup.
pub const SECRET_LIFETIME: Duration = Duration::from_secs(30);

/// Executable names of common browsers (lower case).
const BROWSERS: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "opera_gx.exe",
    "vivaldi.exe",
    "arc.exe",
    "librewolf.exe",
    "waterfox.exe",
    "floorp.exe",
    "zen.exe",
    "chromium.exe",
    "thorium.exe",
    "whale.exe",
    "iexplore.exe",
];

/// Whether `exe_path` (a full path or file name) is a known browser.
pub fn is_browser(exe_path: &str) -> bool {
    let name = exe_path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(exe_path)
        .to_ascii_lowercase();
    BROWSERS.contains(&name.as_str())
}

/// Whether `text` looks like a password, API key or other generated secret:
/// one "word" of 8–128 characters mixing at least three kinds of character
/// (lower case, upper case, digits, symbols) in a fairly random order.
/// Web addresses, file paths and email addresses never count.
pub fn looks_like_secret(text: &str) -> bool {
    let len = text.chars().count();
    if !(8..=128).contains(&len) || text.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    if lower.contains("://")
        || lower.starts_with("www.")
        || lower.starts_with("\\\\")
        || text.get(1..3) == Some(":\\")
        || is_email(text)
    {
        return false;
    }

    #[derive(PartialEq, Clone, Copy)]
    enum Class {
        Lower,
        Upper,
        Digit,
        Symbol,
    }
    let class = |c: char| {
        if c.is_lowercase() {
            Class::Lower
        } else if c.is_uppercase() {
            Class::Upper
        } else if c.is_numeric() {
            Class::Digit
        } else {
            Class::Symbol
        }
    };
    let classes: Vec<Class> = text.chars().map(class).collect();
    let kinds = [Class::Lower, Class::Upper, Class::Digit, Class::Symbol]
        .iter()
        .filter(|k| classes.contains(k))
        .count();
    if kinds < 3 {
        return false;
    }
    // Generated secrets switch between kinds of character often; words, names
    // and identifiers ("my_file_name2") come in long runs of letters.
    let switches = classes.windows(2).filter(|w| w[0] != w[1]).count();
    if (switches as f64) < (len as f64 - 1.0) * 0.35 {
        return false;
    }
    shannon_entropy(text) >= 3.0
}

fn is_email(text: &str) -> bool {
    match text.split_once('@') {
        Some((user, domain)) => !user.is_empty() && domain.contains('.') && !domain.contains('@'),
        None => false,
    }
}

/// Bits per character.
fn shannon_entropy(text: &str) -> f64 {
    let mut counts: HashMap<char, usize> = HashMap::new();
    for c in text.chars() {
        *counts.entry(c).or_default() += 1;
    }
    let n = text.chars().count() as f64;
    counts
        .values()
        .map(|&c| {
            let p = c as f64 / n;
            -p * p.log2()
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_passwords_and_tokens_are_secrets() {
        for s in [
            "x9#Lq2!vRt8z",
            "Tr0ub4dor&3x",
            "hY7$kP2@mN9!",
            "sk-proj-4fG8hJ2kL9mN3pQ7rS1t",
            "ghp_8fK2mP9qL3xR7tY1wZ5vB4nC6dE0aG2hJ",
            "aB3dE5gH7jK9",
            "P@ssw0rd2024!",
        ] {
            assert!(looks_like_secret(s), "{s} should look like a secret");
        }
    }

    #[test]
    fn ordinary_copies_are_not_secrets() {
        for s in [
            "hello",
            "Hello world, how are you?",
            "https://example.com/a?b=1&C=2",
            "www.Example.com/Page1",
            "john.smith42@example.com",
            r"C:\Users\Me\Doc1.txt",
            r"\\server\Share1\x",
            "getElementById",
            "my_variable_name2",
            "SELECT * FROM users;",
            "12345678",
            "2024-12-15",
            "Deskmate",
            "README.md",
            "abcdefghijklmnopqrstuvwxyz",
        ] {
            assert!(!looks_like_secret(s), "{s} should not look like a secret");
        }
        assert!(!looks_like_secret(&"aB3$".repeat(40)), "too long");
    }

    #[test]
    fn browsers_are_recognised_by_path_or_name() {
        assert!(is_browser(
            r"C:\Program Files\Google\Chrome\Application\chrome.exe"
        ));
        assert!(is_browser("MSEDGE.EXE"));
        assert!(is_browser("/usr/lib/firefox/firefox.exe"));
        assert!(!is_browser(r"C:\Windows\notepad.exe"));
        assert!(!is_browser(""));
    }
}
