//! Single `redact()` implementation applied at every output path (§14, AG4).
//!
//! Algorithm (exact): collect every configured secret VALUE (each instance's
//! `api_key_env` value, `server.webhook_token` if non-empty, `[hydra]`
//! `api_key_env` value when present, and the GUI password env value when the
//! GUI is enabled); replace every literal occurrence with
//! `REDACTED` anywhere in the string (query, path segment, userinfo, header,
//! or body) BEFORE any truncation; then defense-in-depth redact query/param
//! values `apikey`, `api_key`, `token`, `key`, the `X-Api-Key` header value,
//! and webhook path tokens as `/webhook/<instance_name>/[TOKEN]`.

use crate::config::Config;
use std::collections::HashMap;
use std::fmt;
use std::io::{self, Write};
use std::sync::{Arc, RwLock};
use tracing_subscriber::fmt::MakeWriter;

pub const REDACTED: &str = "REDACTED";
const MASKED_TOKEN: &str = "[TOKEN]";
const PARAM_NAMES: [&str; 4] = ["apikey", "api_key", "token", "key"];

/// All configured secret values collected from `config`, the single `env`
/// map built once at startup (T10 env source rule), and any API keys added
/// dynamically through the GUI. Clones share the same inner set.
#[derive(Clone, Default)]
pub struct RedactSet {
    secrets: Arc<RwLock<Vec<String>>>,
}

impl fmt::Debug for RedactSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedactSet")
            .field("secrets", &self.secrets())
            .finish()
    }
}

impl PartialEq for RedactSet {
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.secrets, &other.secrets) {
            return true;
        }
        *self.read_secrets() == *other.read_secrets()
    }
}

impl Eq for RedactSet {}

impl RedactSet {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn from_values(values: impl IntoIterator<Item = String>) -> Self {
        let mut secrets: Vec<String> = Vec::new();
        for value in values {
            if !value.is_empty() && !secrets.contains(&value) {
                secrets.push(value);
            }
        }
        Self {
            secrets: Arc::new(RwLock::new(secrets)),
        }
    }

    pub fn add_secret(&self, secret: String) {
        if secret.is_empty() {
            return;
        }
        let mut secrets = self.write_secrets();
        if !secrets.contains(&secret) {
            secrets.push(secret);
        }
    }

    pub fn secrets(&self) -> Vec<String> {
        self.read_secrets().clone()
    }

    pub fn is_empty(&self) -> bool {
        self.read_secrets().is_empty()
    }

    fn read_secrets(&self) -> std::sync::RwLockReadGuard<'_, Vec<String>> {
        self.secrets
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write_secrets(&self) -> std::sync::RwLockWriteGuard<'_, Vec<String>> {
        self.secrets
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Extracts file-sourced secret literals from raw config text for the
/// emergency config-load error path: the `webhook_token` assignment value
/// (double-quoted, single-quoted, or bare), tolerating spaces around `=`
/// and trailing `#` comments. Commented-out lines are ignored.
pub fn secret_values_from_config_text(text: &str) -> Vec<String> {
    let mut values = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(eq) = trimmed.find('=') else {
            continue;
        };
        let key = trimmed[..eq]
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .trim();
        if key != "webhook_token" {
            continue;
        }
        let raw = trimmed[eq + 1..].trim();
        let value = if let Some(rest) = raw.strip_prefix('"') {
            match rest.find('"') {
                Some(end) => rest[..end].to_string(),
                None => rest.to_string(),
            }
        } else if let Some(rest) = raw.strip_prefix('\'') {
            match rest.find('\'') {
                Some(end) => rest[..end].to_string(),
                None => rest.to_string(),
            }
        } else {
            raw.split(|ch: char| ch.is_whitespace() || ch == '#')
                .next()
                .unwrap_or_default()
                .trim_matches(',')
                .to_string()
        };
        if !value.is_empty() && !values.contains(&value) {
            values.push(value);
        }
    }
    values
}

/// Builds the shared [`RedactSet`] from the same `env` map passed to
/// `load_config_with_env` and `hydra::hydra_client_from_config`.
pub fn new_redact_set(config: &Config, env: &HashMap<String, String>) -> RedactSet {
    let mut values: Vec<String> = Vec::new();
    for instance in &config.instances {
        if let Some(value) = env.get(&instance.api_key_env).filter(|v| !v.is_empty()) {
            values.push(value.clone());
        }
    }
    if !config.server.webhook_token.is_empty() {
        values.push(config.server.webhook_token.clone());
    }
    if let Some(hydra) = &config.hydra {
        if let Some(value) = env.get(&hydra.api_key_env).filter(|v| !v.is_empty()) {
            values.push(value.clone());
        }
    }
    if let Ok(Some((_username, password))) = config.gui_credentials(env) {
        values.push(password);
    }
    RedactSet::from_values(values)
}

/// The one `redact()` function for logs, `actions.detail_json`, notify
/// payloads, error messages, panic paths, and HTTP access logs.
pub fn redact(input: &str, set: &RedactSet) -> String {
    let mut out = input.to_string();
    // Longest secrets first so one secret cannot be partially replaced by a
    // shorter secret that is a substring of it.
    let secret_values = set.secrets();
    let mut secrets: Vec<&str> = secret_values
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    for secret in secrets {
        out = out.replace(secret, REDACTED);
    }
    out = mask_webhook_paths(&out);
    out = redact_named_values(&out);
    redact_api_key_headers(&out)
}

fn is_value_delimiter(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '&' | ';' | '?' | '#' | ',' | '"' | '\'' | '<' | '>' | ')' | ']' | '}' | '\\'
        )
}

fn is_name_boundary(prev: char) -> bool {
    prev.is_whitespace() || matches!(prev, '?' | '&' | ';' | ',' | '(' | '[' | '{' | '"' | '\'')
}

fn is_path_segment_end(ch: char) -> bool {
    ch == '/' || is_value_delimiter(ch)
}

/// Replaces values of `apikey`, `api_key`, `token`, and `key` parameters
/// (query strings, header-like pairs, and JSON string fields).
fn redact_named_values(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut pos = 0usize;

    while pos < input.len() {
        let boundary_ok = pos == 0
            || input[..pos]
                .chars()
                .last()
                .is_some_and(|prev| is_name_boundary(prev) || prev == '"' || prev == '\'');
        let name = if boundary_ok {
            PARAM_NAMES
                .iter()
                .find(|name| lower[pos..].starts_with(**name))
                .copied()
        } else {
            None
        };
        if let Some(name) = name {
            let after_name = pos + name.len();
            let separator = input[after_name..]
                .char_indices()
                .find(|(_, ch)| !ch.is_whitespace())
                .map(|(offset, ch)| (after_name + offset, ch))
                .filter(|(_, ch)| *ch == '=' || *ch == ':');
            if let Some((separator_pos, _)) = separator {
                let mut value_pos = separator_pos + 1;
                while value_pos < input.len() && input.as_bytes()[value_pos].is_ascii_whitespace() {
                    value_pos += 1;
                }
                let quote = input[value_pos..]
                    .chars()
                    .next()
                    .filter(|ch| matches!(ch, '"' | '\''));
                if let Some(quote) = quote {
                    value_pos += quote.len_utf8();
                }
                let mut end = value_pos;
                for (offset, ch) in input[value_pos..].char_indices() {
                    if quote == Some('"') && ch == '"'
                        || quote == Some('\'') && ch == '\''
                        || quote.is_none() && is_value_delimiter(ch)
                    {
                        break;
                    }
                    end = value_pos + offset + ch.len_utf8();
                }
                result.push_str(&input[cursor..value_pos]);
                result.push_str(REDACTED);
                cursor = end;
                pos = end;
                continue;
            }
        }
        pos += input[pos..].chars().next().map_or(1, char::len_utf8);
    }
    result.push_str(&input[cursor..]);
    result
}

/// Replaces `X-Api-Key: <value>` header values, case-insensitively.
fn redact_api_key_headers(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let needle = "x-api-key";
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut search = 0usize;

    while let Some(relative) = lower[search..].find(needle) {
        let start = search + relative;
        let boundary_ok = start == 0
            || input[..start]
                .chars()
                .last()
                .is_some_and(|prev| prev.is_whitespace() || matches!(prev, '"' | '\'' | '(' | '['));
        let after = start + needle.len();
        let colon = input[after..]
            .char_indices()
            .find(|(_, ch)| !ch.is_whitespace())
            .map(|(offset, ch)| (after + offset, ch))
            .filter(|(_, ch)| *ch == ':');
        if !boundary_ok || colon.is_none() {
            search = after;
            continue;
        }
        let mut value_pos = colon.unwrap().0 + 1;
        while value_pos < input.len() && input.as_bytes()[value_pos].is_ascii_whitespace() {
            value_pos += 1;
        }
        let mut end = value_pos;
        for (offset, ch) in input[value_pos..].char_indices() {
            if (is_value_delimiter(ch) && !ch.is_whitespace()) || matches!(ch, '\n' | '\r' | '/') {
                break;
            }
            end = value_pos + offset + ch.len_utf8();
        }
        result.push_str(&input[cursor..value_pos]);
        result.push_str(REDACTED);
        cursor = end;
        search = end;
    }
    result.push_str(&input[cursor..]);
    result
}

/// Masks `/webhook/<instance_name>/<token>` to
/// `/webhook/<instance_name>/[TOKEN]` without logging the token.
fn mask_webhook_paths(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let needle = "/webhook/";
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut search = 0usize;

    while let Some(relative) = lower[search..].find(needle) {
        let prefix = search + relative;
        let name_start = prefix + needle.len();
        let name_end = input[name_start..]
            .char_indices()
            .find(|(_, ch)| is_path_segment_end(*ch))
            .map(|(offset, _)| name_start + offset)
            .unwrap_or(input.len());
        if input.as_bytes().get(name_end) != Some(&b'/') {
            search = name_start;
            continue;
        }
        let token_start = name_end + 1;
        let token_end = input[token_start..]
            .char_indices()
            .find(|(_, ch)| is_path_segment_end(*ch))
            .map(|(offset, _)| token_start + offset)
            .unwrap_or(input.len());
        let token = &input[token_start..token_end];
        if token.is_empty() || token == MASKED_TOKEN {
            search = token_end;
            continue;
        }
        result.push_str(&input[cursor..token_start]);
        result.push_str(MASKED_TOKEN);
        cursor = token_end;
        search = token_end;
    }
    result.push_str(&input[cursor..]);
    result
}

/// Installs the process panic hook that redacts panic payloads and locations.
/// Deliberately does not chain the default hook, which would print raw
/// unredacted payloads.
pub fn install_panic_hook(set: Arc<RedactSet>) {
    std::panic::set_hook(Box::new(move |info| {
        let payload = if let Some(text) = info.payload().downcast_ref::<&str>() {
            (*text).to_string()
        } else if let Some(text) = info.payload().downcast_ref::<String>() {
            text.clone()
        } else {
            "Box<dyn Any>".to_string()
        };
        let location = info
            .location()
            .map(|location| location.to_string())
            .unwrap_or_default();
        eprintln!("{}", format_panic_message(&payload, &location, &set));
    }));
}

fn format_panic_message(payload: &str, location: &str, set: &RedactSet) -> String {
    redact(&format!("panic: {payload} at {location}"), set)
}

/// A `MakeWriter` adapter that redacts every line emitted by the tracing
/// formatter before it reaches the underlying writer.
#[derive(Clone)]
pub struct RedactingMakeWriter<M> {
    inner: M,
    set: Arc<RedactSet>,
}

impl<M> RedactingMakeWriter<M> {
    pub fn new(inner: M, set: Arc<RedactSet>) -> Self {
        Self { inner, set }
    }
}

impl<'a, M> MakeWriter<'a> for RedactingMakeWriter<M>
where
    M: MakeWriter<'a>,
{
    type Writer = RedactingWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter {
            inner: self.inner.make_writer(),
            set: self.set.clone(),
            buf: Vec::new(),
        }
    }
}

pub struct RedactingWriter<W: Write> {
    inner: W,
    set: Arc<RedactSet>,
    buf: Vec<u8>,
}

impl<W: Write> RedactingWriter<W> {
    fn flush_line(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let line = String::from_utf8_lossy(&self.buf);
        let safe = redact(&line, &self.set);
        self.buf.clear();
        self.inner.write_all(safe.as_bytes())
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for &byte in buf {
            if byte == b'\n' {
                self.buf.push(byte);
                self.flush_line()?;
            } else {
                self.buf.push(byte);
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_line()?;
        self.inner.flush()
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        let _ = self.flush_line();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_handles_overlapping_secrets_and_is_idempotent() {
        let set = RedactSet::from_values(["short".to_string(), "short-longer".to_string()]);
        let once = redact("a short-longer b short c", &set);
        assert_eq!(once, "a REDACTED b REDACTED c");
        assert_eq!(redact(&once, &set), once);
    }

    #[test]
    fn format_panic_message_redacts_secret_and_path() {
        let set = RedactSet::from_values(["panic-secret".to_string()]);
        let line = format_panic_message(
            "panic-secret at /webhook/sonarr-main/raw-token",
            "src/foo.rs:1:1",
            &set,
        );
        assert!(!line.contains("panic-secret"));
        assert!(!line.contains("raw-token"));
        assert!(line.contains("REDACTED"));
        assert!(line.contains("/webhook/sonarr-main/[TOKEN]"));
    }

    #[test]
    fn redacting_make_writer_redacts_complete_lines() {
        #[derive(Clone, Default)]
        struct Shared(Arc<std::sync::Mutex<Vec<u8>>>);
        struct Writer(Arc<std::sync::Mutex<Vec<u8>>>);
        impl Write for Writer {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        impl<'a> MakeWriter<'a> for Shared {
            type Writer = Writer;
            fn make_writer(&'a self) -> Self::Writer {
                Writer(self.0.clone())
            }
        }

        let shared = Shared::default();
        let set = Arc::new(RedactSet::from_values(["top-secret".to_string()]));
        let mut writer = RedactingMakeWriter::new(shared.clone(), set).make_writer();
        writer
            .write_all(b"{\"msg\":\"top-secret\"}\npartial top-")
            .unwrap();
        writer.flush().unwrap();
        let logs = String::from_utf8(shared.0.lock().unwrap().clone()).unwrap();
        assert!(!logs.contains("top-secret"), "logs leaked: {logs}");
        assert!(logs.contains("REDACTED"));
    }

    #[test]
    fn secret_values_from_config_text_handles_quotes_comments_and_spacing() {
        let text = "\
# webhook_token = \"commented-out-secret\"\n\
[server]\n\
port = 8080\n\
webhook_token = \"double-quoted-secret\" # trailing comment\n\
other = \"not-a-token\"\n";
        assert_eq!(
            secret_values_from_config_text(text),
            vec!["double-quoted-secret".to_string()]
        );
        assert_eq!(
            secret_values_from_config_text("webhook_token='single-quoted' # c\n"),
            vec!["single-quoted".to_string()]
        );
        assert_eq!(
            secret_values_from_config_text("  webhook_token   =   bare-secret  # note\n"),
            vec!["bare-secret".to_string()]
        );
        assert!(secret_values_from_config_text("[server]\nport=1\n").is_empty());
        assert!(secret_values_from_config_text("webhook_token = \"\"\n").is_empty());
    }
}
