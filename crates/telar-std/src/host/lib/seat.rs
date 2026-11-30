use super::{HostStdError, TellKind, short_digest};
use telar_core::protocol::{ExactJson, parse_exact_json};

pub const TELAR_SEAT_ENV: &str = "TELAR_SEAT";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatAddress {
    pub installation: String,
    pub seat: String,
}

impl SeatAddress {
    #[must_use]
    pub fn format_env(&self) -> String {
        format!("{}/{}", self.installation, self.seat)
    }

    pub fn parse_env(raw: &str) -> Result<Self, HostStdError> {
        let Some((installation, seat)) = raw.split_once('/') else {
            return Err(HostStdError::InvalidSeatAddress {
                raw: raw.to_owned(),
            });
        };
        if installation.is_empty()
            || seat.is_empty()
            || seat.contains('/')
            || installation.contains("..")
            || seat.contains("..")
        {
            return Err(HostStdError::InvalidSeatAddress {
                raw: raw.to_owned(),
            });
        }
        Ok(Self {
            installation: installation.to_owned(),
            seat: seat.to_owned(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeatCli<'a> {
    pub addr: &'a SeatAddress,
    pub telar_bin: &'a str,
}

impl SeatCli<'_> {
    #[must_use]
    pub fn command(&self, args: &str) -> String {
        format!(
            "{TELAR_SEAT_ENV}={} {} {args}",
            shell_word(&self.addr.format_env()),
            shell_word(self.telar_bin),
        )
    }
}

fn shell_word(text: &str) -> String {
    let safe = !text.is_empty()
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b':' | b'@' | b'+' | b'-')
        });
    if safe {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

fn command_sentence(cli: SeatCli<'_>) -> String {
    let show = cli.command("show");
    let read = cli.command("read <message>");
    let answer = cli.command("answer <case-or-message> <file>");
    format!("Run `{show}`. Mark a message read with `{read}` and answer with `{answer}`.")
}

#[must_use]
pub fn start_prompt(cli: SeatCli<'_>) -> String {
    format!(
        "You are seat {} of a telar installation. {}",
        cli.addr.format_env(),
        command_sentence(cli),
    )
}

#[must_use]
pub fn nudge_prompt(
    cli: SeatCli<'_>,
    kind: TellKind,
    digest: &str,
    debt_lines: &[String],
    unread_lines: &[String],
) -> String {
    let tag = short_digest(digest);
    let head = match kind {
        TellKind::Work => format!("telar {tag}: you have work."),
        TellKind::Rewake => {
            format!("telar {tag}: your turn ended with this still owed.")
        }
    };
    let mut lines = vec![head];
    lines.extend(debt_lines.iter().cloned());
    lines.extend(unread_lines.iter().cloned());
    lines.push(command_sentence(cli));
    lines.join("\n")
}

fn push_opt(args: &mut Vec<String>, flag: &str, value: Option<&str>) {
    if let Some(v) = value {
        args.push(flag.to_owned());
        args.push(v.to_owned());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeTurnSpec {
    pub prompt: String,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeTurnResult {
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClaudeCodeRunner;

impl ClaudeCodeRunner {
    pub const DEFAULT_BIN: &'static str = "claude";

    #[must_use]
    pub fn turn_args(spec: &ClaudeTurnSpec) -> Vec<String> {
        let mut args = vec![
            String::from("-p"),
            spec.prompt.clone(),
            String::from("--output-format"),
            String::from("json"),
        ];
        push_opt(&mut args, "--resume", spec.session_id.as_deref());
        push_opt(&mut args, "--model", spec.model.as_deref());
        push_opt(&mut args, "--effort", spec.effort.as_deref());
        args
    }

    pub fn parse_turn_output(json: &str) -> Result<ClaudeTurnResult, HostStdError> {
        let trimmed = json.trim();
        if trimmed.is_empty() {
            return Ok(ClaudeTurnResult { session_id: None });
        }
        let parsed =
            parse_exact_json(trimmed).map_err(|err| HostStdError::InvalidRunnerOutput {
                message: err.to_string(),
            })?;
        let session_id = parsed
            .get("session_id")
            .and_then(ExactJson::as_str)
            .map(ToOwned::to_owned);
        Ok(ClaudeTurnResult { session_id })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seat_address_round_trips() {
        let addr = SeatAddress::parse_env("acme/s-000001").unwrap();
        assert_eq!(addr.installation, "acme");
        assert_eq!(addr.seat, "s-000001");
        assert_eq!(addr.format_env(), "acme/s-000001");
        assert!(SeatAddress::parse_env("missing-slash").is_err());
        assert!(SeatAddress::parse_env("acme/a/b").is_err());
        assert!(SeatAddress::parse_env("../s-1").is_err());
    }

    #[test]
    fn claude_runner_builds_args_and_parses_session_id() {
        let args = ClaudeCodeRunner::turn_args(&ClaudeTurnSpec {
            prompt: String::from("hello"),
            session_id: Some(String::from("sess_9")),
            model: Some(String::from("sonnet")),
            effort: Some(String::from("high")),
        });
        assert_eq!(
            args,
            vec![
                "-p",
                "hello",
                "--output-format",
                "json",
                "--resume",
                "sess_9",
                "--model",
                "sonnet",
                "--effort",
                "high"
            ]
        );
        let parsed = ClaudeCodeRunner::parse_turn_output(r#"{"session_id":"sess_9"}"#).unwrap();
        assert_eq!(parsed.session_id.as_deref(), Some("sess_9"));
    }

    #[test]
    fn prompts_embed_seat_env_and_binary_for_show_read_and_answer() {
        let addr = SeatAddress {
            installation: String::from("acme"),
            seat: String::from("s-000001"),
        };
        let cli = SeatCli {
            addr: &addr,
            telar_bin: "/opt/telar/bin/telar",
        };
        let start = start_prompt(cli);
        assert!(start.contains("`TELAR_SEAT=acme/s-000001 /opt/telar/bin/telar show`"));
        assert!(start.contains("`TELAR_SEAT=acme/s-000001 /opt/telar/bin/telar read <message>`"));
        assert!(start.contains(
            "`TELAR_SEAT=acme/s-000001 /opt/telar/bin/telar answer <case-or-message> <file>`"
        ));

        let nudge = nudge_prompt(
            cli,
            TellKind::Work,
            "abcdef0123456789",
            &[String::from("- worker owes `empty` on case c-000001")],
            &[],
        );
        assert!(nudge.contains("`TELAR_SEAT=acme/s-000001 /opt/telar/bin/telar show`"));
        assert!(nudge.contains("`TELAR_SEAT=acme/s-000001 /opt/telar/bin/telar read <message>`"));
        assert!(nudge.contains(
            "`TELAR_SEAT=acme/s-000001 /opt/telar/bin/telar answer <case-or-message> <file>`"
        ));

        let spaced = SeatCli {
            addr: &addr,
            telar_bin: "/tmp/my bin/telar",
        };
        assert_eq!(
            spaced.command("show"),
            "TELAR_SEAT=acme/s-000001 '/tmp/my bin/telar' show"
        );
    }
}
