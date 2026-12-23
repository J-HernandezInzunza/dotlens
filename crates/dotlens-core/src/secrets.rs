//! The secret scan run on every capture: known token shapes, credentials in URLs, and
//! literal values under secret-like keys. Line-based, so it reads JSON, YAML, TOML, INI, shell
//! and `.npmrc` alike, and each finding has a line to fingerprint.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::manifest::AllowedSecret;

/// One line that looks like it holds a secret. Never holds the value itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub rule: &'static str,
    /// 1-based.
    pub line: usize,
    /// `sha256:<hex>` of the trimmed line, so an allowed finding blocks again when the line
    /// changes.
    pub fingerprint: String,
    /// The line with every secret replaced by `****`, for showing the user.
    pub masked: String,
}

impl Finding {
    pub fn is_allowed(&self, repo_path: &str, allow: &[AllowedSecret]) -> bool {
        allow.iter().any(|allowed| {
            allowed.file == repo_path
                && allowed.rule == self.rule
                && allowed.fingerprint == self.fingerprint
        })
    }
}

/// Every finding in `text`, at most one per line.
pub fn scan_text(text: &str) -> Vec<Finding> {
    text.lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let (rule, _) = find_in_line(line)?;
            let digest = Sha256::digest(line.trim().as_bytes());
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            Some(Finding {
                rule,
                line: index + 1,
                fingerprint: format!("sha256:{hex}"),
                masked: mask_line(line),
            })
        })
        .collect()
}

/// Each line of `text` with every secret replaced by `****`, for showing in a diff. Inside a
/// private key block, whole lines are masked: only the header line matches a rule.
pub(crate) fn mask_lines(text: &str) -> Vec<String> {
    let mut in_key = false;
    text.lines()
        .map(|line| {
            if in_key {
                in_key = !line.contains("-----END ");
                return "****".to_string();
            }
            in_key = PRIVATE_KEY_BEGIN.is_match(line) && !line.contains("-----END ");
            mask_line(line)
        })
        .collect()
}

/// `line` with every secret masked, searching again after each one.
fn mask_line(line: &str) -> String {
    let mut masked = String::new();
    let mut rest = line;
    while let Some((_, secret)) = find_in_line(rest) {
        if secret.is_empty() {
            break;
        }
        masked.push_str(&rest[..secret.start]);
        masked.push_str("****");
        rest = &rest[secret.end..];
    }
    masked.push_str(rest);
    masked
}

static PRIVATE_KEY_BEGIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----BEGIN [A-Z ]*PRIVATE KEY( BLOCK)?-----").expect("built-in rule compiles")
});

/// The first rule that matches, and the byte range of the secret to mask.
fn find_in_line(line: &str) -> Option<(&'static str, std::ops::Range<usize>)> {
    for (rule, regex) in TOKEN_RULES.iter() {
        if let Some(captures) = regex.captures(line) {
            // Rules with a group mark just the secret part (the password in a URL).
            let secret = captures.get(1).or_else(|| captures.get(0))?;
            return Some((rule, secret.range()));
        }
    }
    ASSIGNMENT.captures_iter(line).find_map(|captures| {
        let words = words(&captures["key"]);
        let explicit = is_password_key(&words);
        if !explicit && !is_secret_key(&words) || names_a_command_or_path(&words) {
            return None;
        }
        let value = ["dq", "sq", "bare"]
            .iter()
            .find_map(|group| captures.name(group))?;
        is_literal_secret(value.as_str(), explicit).then(|| ("secret-assignment", value.range()))
    })
}

/// `key = value`, `key: value`, `"key": "value"`, `export KEY=value`. A quoted value is taken
/// whole, spaces included.
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?P<key>[A-Za-z0-9_-]+)["']?\s*[:=]\s*"#,
        r#"(?:"(?P<dq>[^"]*)"|'(?P<sq>[^']*)'"#,
        r#"|(?P<bare>\$\{[^}\s]*\}|(?:Bearer\s+|Basic\s+)?[^"'\s,;}]+))"#,
    ))
    .expect("built-in rule compiles")
});

/// Keys that hold a password outright, so even a short value counts.
fn is_password_key(words: &[String]) -> bool {
    words
        .iter()
        .any(|w| matches!(w.as_str(), "password" | "passwd" | "pwd" | "pass"))
}

/// A key whose words name a secret: `apiKey`, `ANTHROPIC_API_KEY`, `_authToken`,
/// `client_secret`, `client-key-data`. `max_tokens` and `tokenizer` aren't.
fn is_secret_key(words: &[String]) -> bool {
    let single = |word: &String| {
        matches!(
            word.as_str(),
            "token"
                | "secret"
                | "auth"
                | "authorization"
                | "credential"
                | "credentials"
                | "apikey"
                | "cookie"
        )
    };
    let pair = |pair: &[String]| {
        matches!(
            (pair[0].as_str(), pair[1].as_str()),
            ("api" | "private" | "access" | "secret" | "client", "key")
        )
    };
    words.iter().any(single) || words.windows(2).any(pair)
}

/// `password_command`, `credential_helper`, `token_file`: the value says where a secret comes
/// from, not what it is.
fn names_a_command_or_path(words: &[String]) -> bool {
    words.iter().any(|w| {
        matches!(
            w.as_str(),
            "command" | "cmd" | "helper" | "file" | "path" | "prompt" | "length" | "policy"
        )
    })
}

/// Lowercase words, split on anything not a letter or digit and at camelCase humps.
fn words(key: &str) -> Vec<String> {
    let mut words = Vec::new();
    for part in key.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut word = String::new();
        let mut previous_lower = false;
        for c in part.chars() {
            if c.is_ascii_uppercase() && previous_lower && !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            previous_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
            word.push(c.to_ascii_lowercase());
        }
        if !word.is_empty() {
            words.push(word);
        }
    }
    words
}

/// A literal that could be a secret: not a reference, placeholder or template by its exact
/// shape, not a boolean, and long enough (any length under a password key).
fn is_literal_secret(value: &str, password_key: bool) -> bool {
    let value = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("Basic "))
        .unwrap_or(value)
        .trim();
    let boolean = matches!(
        value.to_ascii_lowercase().as_str(),
        "true" | "false" | "yes" | "no" | "on" | "off" | "null" | "none"
    );
    let long_enough = if password_key {
        !value.is_empty()
    } else {
        value.len() >= 8 && !value.bytes().all(|b| b.is_ascii_digit())
    };
    long_enough && !boolean && !REFERENCE.is_match(value)
}

/// `${VAR}`, `$VAR`, `%(name)s`, `%VAR%`, `{{ … }}`, `<placeholder>`, or `!command args`.
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:\$\{[^}]+\}|\$[A-Za-z_][A-Za-z0-9_]*|%\([A-Za-z_]\w*\)s|%[A-Za-z_]\w*%",
        r"|\{\{.*\}\}|<[^<>]+>|![a-z][\w.-]*\s+\S.*)$",
    ))
    .expect("built-in rule compiles")
});

/// Known token shapes, checked before the key-based rule. Names follow gitleaks where one exists.
static TOKEN_RULES: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    [
        ("anthropic-api-key", r"\bsk-ant-[A-Za-z0-9_-]{20,}"),
        (
            "openai-api-key",
            r"\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{32,}",
        ),
        ("stripe-key", r"\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{24,}"),
        (
            "github-token",
            r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36}\b",
        ),
        ("github-fine-grained-pat", r"\bgithub_pat_[A-Za-z0-9_]{22,}"),
        ("gitlab-pat", r"\bglpat-[A-Za-z0-9_-]{20,}"),
        ("npm-access-token", r"\bnpm_[A-Za-z0-9]{36}\b"),
        ("shopify-token", r"\bshp(?:at|ss|ca|pa)_[a-fA-F0-9]{32}\b"),
        (
            "slack-token",
            r"\b(?:xox[abprs]-[A-Za-z0-9-]{10,}|xapp-\d-[A-Za-z0-9-]{10,})",
        ),
        (
            "slack-webhook",
            r"https://hooks\.slack\.com/services/[A-Za-z0-9/_]{20,}",
        ),
        ("google-api-key", r"\bAIza[0-9A-Za-z_-]{35}"),
        ("google-oauth-token", r"\bya29\.[0-9A-Za-z_-]{20,}"),
        ("huggingface-token", r"\bhf_[A-Za-z]{34}\b"),
        ("docker-pat", r"\bdckr_pat_[A-Za-z0-9_-]{20,}"),
        ("atlassian-token", r"\bATATT3[A-Za-z0-9_=-]{20,}"),
        ("aws-access-key-id", r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b"),
        (
            "private-key",
            r"-----BEGIN [A-Z ]*PRIVATE KEY( BLOCK)?-----",
        ),
        (
            "jwt",
            r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
        ),
        (
            "url-credentials",
            r"\b[a-z][a-z0-9+.-]*://[^/\s:@]+:([^/\s:@]{3,})@",
        ),
    ]
    .into_iter()
    .map(|(name, pattern)| (name, Regex::new(pattern).expect("built-in rule compiles")))
    .collect()
});

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str) -> Vec<&'static str> {
        scan_text(text).into_iter().map(|f| f.rule).collect()
    }

    // Built from parts so this file never holds a whole token.
    fn token(prefix: &str, len: usize) -> String {
        format!("{prefix}{}", &"a1B2".repeat(len / 4 + 1)[..len])
    }

    #[test]
    fn known_token_shapes_are_found() {
        let cases = [
            (token("sk-ant-api03-", 40), "anthropic-api-key"),
            (token("sk-proj-", 48), "openai-api-key"),
            (token("ghp_", 36), "github-token"),
            (token("gho_", 36), "github-token"),
            (token("github_pat_", 40), "github-fine-grained-pat"),
            (token("npm_", 36), "npm-access-token"),
            (token("xoxb-", 30), "slack-token"),
            ("AKIA".to_string() + "ABCDEFGHIJKLMNOP", "aws-access-key-id"),
            (
                format!("-----BEGIN {}PRIVATE KEY-----", "OPENSSH "),
                "private-key",
            ),
            (
                format!(
                    "{}.{}.{}",
                    token("eyJ", 20),
                    token("eyJ", 20),
                    token("", 20)
                ),
                "jwt",
            ),
            (
                format!("url = https://me:{}@example.com/repo", token("", 12)),
                "url-credentials",
            ),
        ];
        for (text, rule) in cases {
            assert_eq!(rules(&format!("value {text} end")), [rule], "{text}");
        }
    }

    #[test]
    fn literal_values_under_secret_keys_are_found_in_every_format() {
        let value = token("", 24);
        for line in [
            format!(r#"  "apiKey": "{value}","#),
            format!(r#"  "ANTHROPIC_API_KEY": "{value}""#),
            format!("oauth_token: {value}"),
            format!("password = \"{value}\""),
            format!("export GITHUB_TOKEN={value}"),
            format!("//registry.npmjs.org/:_authToken={value}"),
            format!("client_secret={value}"),
            format!(r#"  "Authorization": "Bearer {value}""#),
            format!("privateKey: '{value}'"),
        ] {
            assert_eq!(rules(&line), ["secret-assignment"], "{line}");
        }
    }

    #[test]
    fn references_and_harmless_values_are_not_findings() {
        for line in [
            r#""apiKey": "${OPENAI_API_KEY}""#,
            r#""apiKey": "$OPENAI_API_KEY""#,
            r#""apiKey": "!op read op://vault/openai/key""#,
            "//registry.npmjs.org/:_authToken=${NPM_TOKEN}",
            r#""max_tokens": 4096"#,
            r#""tokenizer": "cl100k_base_tokenizer""#,
            "password_command = \"pass show mail\"",
            r#""apiKey": "<your-api-key-here>""#,
            "auth = true",
            r#""token": """#,
            r#""token": "short""#,
            r#""token": "1234567890""#,
            "credential.helper = osxkeychain",
            "url = https://github.com/owner/repo.git",
        ] {
            assert!(rules(line).is_empty(), "{line}: {:?}", rules(line));
        }
    }

    #[test]
    fn more_token_shapes_are_found() {
        let hex = "0123456789abcdef0123456789abcdef";
        let cases = [
            (format!("shpat_{hex}"), "shopify-token"),
            (format!("shpss_{hex}"), "shopify-token"),
            (token("sk_live_", 24), "stripe-key"),
            (token("rk_test_", 24), "stripe-key"),
            (token("glpat-", 20), "gitlab-pat"),
            (token("AIza", 35), "google-api-key"),
            (token("ya29.", 30), "google-oauth-token"),
            (
                format!("hf_{}", &"abcdefghij".repeat(4)[..34]),
                "huggingface-token",
            ),
            (token("xapp-1-", 20), "slack-token"),
            (
                format!("https://hooks.slack.com/services/{}", token("T0/B0/", 24)),
                "slack-webhook",
            ),
            (token("dckr_pat_", 24), "docker-pat"),
            (token("ATATT3", 30), "atlassian-token"),
            (
                format!("url = https://me:{}@example.com", "abc"),
                "url-credentials",
            ),
        ];
        for (text, rule) in cases {
            assert_eq!(rules(&format!("value {text} end")), [rule], "{text}");
        }
    }

    #[test]
    fn quoted_values_with_spaces_and_short_passwords_are_found() {
        for line in [
            r#"password = "correct horse battery""#,
            "password: 'hunter2'",
            "db_pwd = s3cret",
            "pass = abc123",
            "cookie = session=0123456789",
            "    client-key-data: LS0tLS1CRUdJTiBSU0EgUFJJVkFURSBLRVkt",
        ] {
            assert_eq!(rules(line), ["secret-assignment"], "{line}");
        }
    }

    #[test]
    fn values_that_only_look_like_references_are_found() {
        for line in [
            r#"password = "!Qaz2wsx-edc""#,
            r#"password = "$ecret-passphrase""#,
            r#"password = "%rand0m-value""#,
            r#"password = "<not a placeholder""#,
        ] {
            assert_eq!(rules(line), ["secret-assignment"], "{line}");
        }
    }

    #[test]
    fn structural_references_and_named_commands_stay_quiet() {
        for line in [
            r#"password = "${DB_PASSWORD:-}""#,
            r#"password = "%(db_password)s""#,
            r#""apiKey": "!security find-generic-password -w -s openai""#,
            r#"password_command = "pass show mail""#,
            "credential_helper = osxkeychain",
            "pass: true",
            r#"password = "{{ .password }}""#,
        ] {
            assert!(rules(line).is_empty(), "{line}: {:?}", rules(line));
        }
    }

    #[test]
    fn one_finding_per_line_with_the_token_rule_first() {
        let line = format!(r#""ANTHROPIC_API_KEY": "{}""#, token("sk-ant-api03-", 40));

        assert_eq!(rules(&line), ["anthropic-api-key"]);
    }

    #[test]
    fn findings_carry_line_numbers_and_a_masked_line() {
        let secret = token("ghp_", 36);
        let text = format!("[user]\n  name = me\n  token = {secret}\n");

        let findings = scan_text(&text);

        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].line, 3);
        assert!(
            !findings[0].masked.contains(&secret),
            "{}",
            findings[0].masked
        );
        assert!(
            findings[0].masked.contains("token = ****"),
            "{}",
            findings[0].masked
        );
    }

    #[test]
    fn a_finding_masks_every_secret_on_its_line() {
        let line = r#"{"apiKey": "abcdefgh12345", "token": "zyxwvuts98765"}"#;

        let findings = scan_text(line);

        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].masked, r#"{"apiKey": "****", "token": "****"}"#);
    }

    #[test]
    fn the_fingerprint_follows_the_line_not_its_position() {
        let secret = token("ghp_", 36);
        let a = &scan_text(&format!("token = {secret}\n"))[0];
        let moved = &scan_text(&format!("# new comment\ntoken = {secret}\n"))[0];
        let changed = &scan_text(&format!("token = {}\n", token("ghp_x", 36)))[0];

        assert!(a.fingerprint.starts_with("sha256:"));
        assert_eq!(a.fingerprint, moved.fingerprint);
        assert_ne!(a.fingerprint, changed.fingerprint);
    }

    #[test]
    fn an_allow_entry_matches_file_rule_and_fingerprint() {
        let finding = &scan_text(&format!("token = {}\n", token("ghp_", 36)))[0];
        let allow = |file: &str, rule: &str, fingerprint: &str| AllowedSecret {
            file: file.into(),
            rule: rule.into(),
            fingerprint: fingerprint.into(),
        };

        let exact = allow("base/.gitconfig", "github-token", &finding.fingerprint);
        assert!(finding.is_allowed("base/.gitconfig", std::slice::from_ref(&exact)));
        assert!(!finding.is_allowed("work/.gitconfig", &[exact]));
        assert!(!finding.is_allowed(
            "base/.gitconfig",
            &[allow("base/.gitconfig", "jwt", &finding.fingerprint)]
        ));
        assert!(!finding.is_allowed(
            "base/.gitconfig",
            &[allow("base/.gitconfig", "github-token", "sha256:00")]
        ));
    }

    #[test]
    fn masking_hides_every_secret_on_a_line_and_keeps_the_rest() {
        let first = token("ghp_", 36);
        let second = token("", 24);
        let text = format!("plain = 1\ntoken = {first} password = \"{second}\"\n");

        let masked = mask_lines(&text);

        assert_eq!(masked[0], "plain = 1");
        assert!(!masked[1].contains(&first) && !masked[1].contains(&second));
        assert!(masked[1].starts_with("token = ****"));
    }

    #[test]
    fn masking_hides_the_body_of_a_private_key_block() {
        let body = token("", 64);
        let text = format!(
            "before\n-----BEGIN {k}PRIVATE KEY-----\n{body}\n{body}\n{body}\n-----END {k}PRIVATE KEY-----\nafter",
            k = "OPENSSH "
        );

        let masked = mask_lines(&text);

        assert_eq!(masked.len(), 7);
        assert_eq!(masked[0], "before");
        assert_eq!(masked[2..5], ["****"; 3]);
        assert_eq!(masked[6], "after");
        assert!(masked.iter().all(|line| !line.contains(&body)));
    }
}
