use super::{HostStdError, TellKind, short_digest};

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
        "You are seat {} of a telar installation.",
        cli.addr.format_env(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StuckSeatNotice {
    pub seat: String,
    pub role: String,
    pub thread: Option<String>,
    pub error: Option<String>,
    pub debt_lines: Vec<String>,
    pub unread_lines: Vec<String>,
    pub last_reply: Option<String>,
    pub next_backoff_ms: Option<i64>,
}

fn format_backoff_ms(ms: i64) -> String {
    if ms <= 0 {
        String::from("0ms")
    } else if ms.rem_euclid(60_000) == 0 {
        format!("{}m", ms.div_euclid(60_000))
    } else if ms.rem_euclid(1_000) == 0 {
        format!("{}s", ms.div_euclid(1_000))
    } else {
        format!("{ms}ms")
    }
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
        TellKind::Standby => format!(
            "telar {tag}: you are seated and standing by (no immediate action needed until a person messages you or new work arrives)."
        ),
        TellKind::Rewake => {
            format!("telar {tag}: your turn ended with this still owed.")
        }
        TellKind::StuckRewake => {
            format!("telar {tag}: you are marked stuck and this is still owed.")
        }
    };
    let mut lines = vec![head];
    lines.extend(debt_lines.iter().cloned());
    lines.extend(unread_lines.iter().cloned());
    lines.push(command_sentence(cli));
    lines.join("\n")
}

#[must_use]
pub fn stuck_notice_prompt(cli: SeatCli<'_>, notices: &[StuckSeatNotice]) -> String {
    let mut lines = vec![String::from(
        "telar stuck-seat notice: the following seat(s) are stuck and will be re-woken with backoff:",
    )];
    for n in notices {
        let thread = n.thread.as_deref().filter(|t| !t.is_empty()).unwrap_or("-");
        lines.push(format!(
            "- seat {} (role {}, thread {thread})",
            n.seat, n.role
        ));
        let reason = n.error.as_deref().map_or_else(
            || String::from("turn ended with unchanged work after re-wake"),
            |err| format!("wake failed ({err})"),
        );
        lines.push(format!("  reason: {reason}"));
        if let Some(ms) = n.next_backoff_ms {
            lines.push(format!("  next re-wake: in {}", format_backoff_ms(ms)));
        }
        lines.extend(
            n.debt_lines
                .iter()
                .chain(&n.unread_lines)
                .map(|l| format!("  {l}")),
        );
        if let Some(reply) = n.last_reply.as_deref().filter(|r| !r.is_empty()) {
            lines.push(format!("  last reply: {reply}"));
        }
    }
    lines.push(command_sentence(cli));
    lines.join("\n")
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
        assert_eq!(start, "You are seat acme/s-000001 of a telar installation.");
        assert!(!start.contains("show"));

        let nudge = nudge_prompt(
            cli,
            TellKind::Work,
            "abcdef0123456789",
            &[String::from("- worker owes `empty` on case c-000001")],
            &[],
        );
        let show_cmd = "`TELAR_SEAT=acme/s-000001 /opt/telar/bin/telar show`";
        let read_cmd = "`TELAR_SEAT=acme/s-000001 /opt/telar/bin/telar read <message>`";
        let answer_cmd =
            "`TELAR_SEAT=acme/s-000001 /opt/telar/bin/telar answer <case-or-message> <file>`";
        assert!(nudge.contains(show_cmd));
        assert!(nudge.contains(read_cmd));
        assert!(nudge.contains(answer_cmd));

        let combined = format!("{start}\n\n{nudge}");
        assert_eq!(combined.matches(show_cmd).count(), 1);
        assert_eq!(combined.matches(read_cmd).count(), 1);
        assert_eq!(combined.matches(answer_cmd).count(), 1);

        let spaced = SeatCli {
            addr: &addr,
            telar_bin: "/tmp/my bin/telar",
        };
        assert_eq!(
            spaced.command("show"),
            "TELAR_SEAT=acme/s-000001 '/tmp/my bin/telar' show"
        );
    }

    #[test]
    fn standby_nudge_prompt_describes_standby_without_claiming_work() {
        let addr = SeatAddress {
            installation: String::from("acme"),
            seat: String::from("s-000001"),
        };
        let cli = SeatCli {
            addr: &addr,
            telar_bin: "/opt/telar/bin/telar",
        };
        let prompt = nudge_prompt(
            cli,
            TellKind::Standby,
            "abcdef0123456789",
            &[String::from("- worker owes `empty` on case c-000001")],
            &[],
        );
        assert!(prompt.starts_with(
            "telar abcdef012345: you are seated and standing by (no immediate action needed until a person messages you or new work arrives)."
        ));
        assert!(!prompt.contains("you have work."));
        assert!(prompt.contains("- worker owes `empty` on case c-000001"));
    }
}
