//! Injection-safe request framing for direct and SSH forced-command entrypoints.

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

pub const ARGUMENT_PREFIX: &str = "__nixbot_argv64";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestSource {
    LocalArguments,
    EncodedArguments,
    ForcedCommandEncoded,
    ForcedCommandSimple,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HydratedRequest {
    pub arguments: Vec<String>,
    pub source: RequestSource,
}

pub fn encode_arguments<S: AsRef<str>>(arguments: &[S]) -> Result<String> {
    if arguments.is_empty() {
        bail!("empty argv cannot be framed");
    }
    let mut framed = Vec::new();
    for argument in arguments {
        let argument = argument.as_ref();
        if argument.as_bytes().contains(&0) {
            bail!("argv cannot contain NUL bytes");
        }
        framed.extend_from_slice(argument.as_bytes());
        framed.push(0);
    }
    Ok(STANDARD.encode(framed))
}

pub fn decode_arguments(encoded: &str) -> Result<Vec<String>> {
    if encoded.is_empty() {
        bail!("empty encoded argv payload");
    }
    let decoded = STANDARD
        .decode(encoded)
        .context("decode base64 argv payload")?;
    if decoded.last() != Some(&0) {
        bail!("encoded argv payload is not NUL terminated");
    }
    decoded[..decoded.len() - 1]
        .split(|byte| *byte == 0)
        .map(|argument| {
            String::from_utf8(argument.to_vec()).context("encoded argv contains invalid UTF-8")
        })
        .collect()
}

fn decode_frame(arguments: &[String]) -> Result<Vec<String>> {
    let [_, encoded] = arguments else {
        bail!("expected exactly one encoded argv payload");
    };
    decode_arguments(encoded)
}

pub fn original_command() -> Result<Option<String>> {
    match std::env::var("SSH_ORIGINAL_COMMAND") {
        Ok(command) => Ok(Some(command)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => bail!("SSH_ORIGINAL_COMMAND must be UTF-8"),
    }
}

pub fn hydrate_arguments(
    arguments: &[String],
    ssh_original_command: Option<&str>,
) -> Result<HydratedRequest> {
    if arguments
        .first()
        .is_some_and(|value| value == ARGUMENT_PREFIX)
    {
        return Ok(HydratedRequest {
            arguments: decode_frame(arguments)?,
            source: RequestSource::EncodedArguments,
        });
    }

    let Some(command) = ssh_original_command.filter(|_| arguments.is_empty()) else {
        return Ok(HydratedRequest {
            arguments: arguments.to_vec(),
            source: RequestSource::LocalArguments,
        });
    };

    if let Some((ARGUMENT_PREFIX, encoded)) = command.split_once(' ') {
        return Ok(HydratedRequest {
            arguments: decode_arguments(encoded)?,
            source: RequestSource::ForcedCommandEncoded,
        });
    }
    if command.chars().any(is_forbidden_shell_character) {
        bail!(
            "unsupported SSH forced-command syntax; use nixbot --ci-trigger or an unquoted simple argv form"
        );
    }

    let mut words = command.split_ascii_whitespace().peekable();
    words.next_if_eq(&"--");
    words.next_if(|word| is_nixbot_name(word));
    let mut decoded = words.map(str::to_owned).collect::<Vec<_>>();
    if decoded
        .first()
        .is_some_and(|argument| argument == ARGUMENT_PREFIX)
    {
        decoded = decode_frame(&decoded)?;
    }
    Ok(HydratedRequest {
        arguments: decoded,
        source: RequestSource::ForcedCommandSimple,
    })
}

fn is_nixbot_name(argument: &str) -> bool {
    matches!(argument.rsplit('/').next(), Some("nixbot" | "nixbot.sh"))
}

fn is_forbidden_shell_character(character: char) -> bool {
    matches!(
        character,
        '\r' | '\n'
            | '\0'
            | '`'
            | '$'
            | '('
            | ')'
            | '{'
            | '}'
            | ';'
            | '&'
            | '|'
            | '<'
            | '>'
            | '\\'
            | '\''
            | '"'
    )
}
