//! Hides secrets in container environment variables.

use crate::model::docker::EnvVariable;

/// Fixed length, so that it does not give away the length of the value.
const MASK: &str = "********";

/// Parts of a variable's name that mark its value as a secret.
const SECRET_KEYS: [&str; 7] = [
    "PASSWORD",
    "PASSWD",
    "SECRET",
    "TOKEN",
    "API_KEY",
    "PRIVATE_KEY",
    "CREDENTIAL",
];

/// Masks the values that look like secrets, in place.
pub fn env_variables(vars: &mut [EnvVariable]) {
    for v in vars {
        if is_secret_key(&v.key) {
            v.value = MASK.into();
        } else {
            v.value = mask_url_passwords(&v.value);
        }
    }
}

fn is_secret_key(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    SECRET_KEYS.iter().any(|s| key.contains(s))
}

/// Masks the password of every `scheme://user:password@host` in `value`.
fn mask_url_passwords(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some((_, start)) = find_scheme(rest) {
        let (before, url) = rest.split_at(start);
        out.push_str(before);
        rest = url;
        if let Some((start, end)) = url_password(url) {
            out.push_str(&url[..start]);
            out.push_str(MASK);
            rest = &url[end..];
        }
    }
    out + rest
}

/// Where the first `scheme://` in `s` starts and ends.
fn find_scheme(s: &str) -> Option<(usize, usize)> {
    s.match_indices("://").find_map(|(i, sep)| {
        let name = s[..i]
            .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            .len();
        // A scheme starts with a letter.
        let start = name + s[name..i].find(|c: char| c.is_ascii_alphabetic())?;
        Some((start, i + sep.len()))
    })
}

/// Where the password is in `url`, which starts after the `://` and may be
/// followed by more text.
///
/// A password may hold characters that should have been percent-encoded, even
/// `@`, `/` or whitespace, so it is taken to end at the last `@` before the
/// next URL. That can hide some of what follows, but does not show a part of
/// the password.
fn url_password(url: &str) -> Option<(usize, usize)> {
    let authority = url
        .split(|c: char| matches!(c, '/' | '?' | '#') || c.is_whitespace())
        .next()?;
    let colon = authority.find(':')?;
    if is_host_port(authority, colon) {
        return None;
    }
    let next_url = find_scheme(url).map_or(url.len(), |(start, _)| start);
    let end = url[..next_url].rfind('@').or_else(|| url.rfind('@'))?;
    (colon < end).then_some((colon + 1, end))
}

/// Whether `authority` is `host:port`, or several with commas in between, and
/// so has no password.
fn is_host_port(authority: &str, colon: usize) -> bool {
    let after = &authority[colon + 1..];
    let port = after.split(',').next().unwrap_or("");
    !after.contains('@') && (authority.starts_with('[') || port.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masked(key: &str, value: &str) -> String {
        let mut vars = [EnvVariable {
            key: key.into(),
            value: value.into(),
        }];
        env_variables(&mut vars);
        assert_eq!(vars[0].key, key);
        let [v] = vars;
        v.value
    }

    #[test]
    fn secret_keys_are_masked_whatever_the_length() {
        for key in [
            "APP_DB_PASSWORD",
            "MYSQL_PASSWD",
            "CLIENT_SECRET_V2",
            "github_token",
            "Api_Key",
            "SSH_PRIVATE_KEY",
            "CREDENTIALS",
        ] {
            assert_eq!(masked(key, "x"), "********", "{key}");
            assert_eq!(masked(key, "a much longer value"), "********", "{key}");
        }
    }

    #[test]
    fn an_empty_secret_is_masked_too() {
        assert_eq!(masked("DB_PASSWORD", ""), "********");
    }

    #[test]
    fn url_passwords_are_masked_whatever_the_key() {
        for (value, want) in [
            (
                "postgres://user:pw@host/db",
                "postgres://user:********@host/db",
            ),
            (
                "jdbc:postgresql://user:pw@host",
                "jdbc:postgresql://user:********@host",
            ),
            ("redis://:pw@host:6379", "redis://:********@host:6379"),
            ("http://u:123@h:80/", "http://u:********@h:80/"),
            ("http://u:12,ab@h/", "http://u:********@h/"),
            ("http://u:@h/", "http://u:********@h/"),
            ("http://a@b.c:pw@h/", "http://a@b.c:********@h/"),
            (
                "amqp://a:b@h1,amqp://c:d@h2/x http://e:f@h3",
                "amqp://a:********@h1,amqp://c:********@h2/x http://e:********@h3",
            ),
            ("ftp://h:21 http://u:p@h", "ftp://h:21 http://u:********@h"),
            (
                "postgres://użytkownik:hasło@host",
                "postgres://użytkownik:********@host",
            ),
        ] {
            assert_eq!(masked("DATABASE", value), want, "{value:?}");
        }
    }

    /// Such passwords should have been percent-encoded, but must not leak.
    #[test]
    fn unescaped_url_passwords_are_masked_completely() {
        for password in [
            "p:w",
            "p@w",
            "p/w",
            "p/w#1?2",
            "pa@ss/word",
            "pa/ss@word",
            "pa\tss",
            "pa\r\nss",
            "pa ss",
            "p@a\ts/s",
            "p://w",
            "ż/ó@ł",
        ] {
            assert_eq!(
                masked("DATABASE", &format!("postgres://user:{password}@host/db")),
                "postgres://user:********@host/db",
                "{password:?}"
            );
        }
        // Where the password ends is a guess here: hide too much, not too little.
        assert_eq!(
            masked("DATABASE", "http://u:p@h/?to=a@b"),
            "http://u:********@b"
        );
    }

    #[test]
    fn other_values_are_unchanged() {
        for value in [
            "1.2.3",
            "",
            "/usr/local/bin:/usr/bin",
            "user:name@example.com",
            "https://example.com/a:b@c",
            "https://example.com admin:x@example.com",
            "http://host:8080/@scope/pkg",
            "http://host:8080\nadmin@example.com",
            "http://[::1]:8080/@scope/pkg",
            "https://user@example.com/",
            "https://user@example.com:8080/@scope/pkg",
            "://",
            "://foo:bar@baz",
            "1://foo:bar@baz",
            "mongodb://h1:27017,h2:27017/db?owner=a@b",
        ] {
            assert_eq!(masked("APP_VERSION", value), value);
        }
    }
}
