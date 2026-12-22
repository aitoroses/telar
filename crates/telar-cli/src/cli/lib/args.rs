use super::ask::AskArgs;
use super::attach::AttachArgs;
use super::build::BuildArgs;
use super::completion::{self, CaseCompleter};
use super::draft::{SeatAnswerArgs, SeatAnswerMode};
use super::explore::ExploreArgs;
use super::query::QueryArgs;
use super::reply::ReplyArgs;
use super::send::SendArgs;
use super::wait_withdraw::{WaitArgs, WithdrawArgs};
use anstream::ColorChoice;
use anstyle::{AnsiColor, Style};
use clap::builder::{NonEmptyStringValueParser, Styles};
use clap::{Parser, Subcommand, ValueEnum};
use clap_complete::engine::{ArgValueCandidates, ArgValueCompleter};
use telar_core::protocol::FactId;

const STYLES: Styles = Styles::styled()
    .header(Style::new().bold())
    .usage(Style::new().bold())
    .literal(AnsiColor::Cyan.on_default())
    .placeholder(AnsiColor::Green.on_default())
    .error(AnsiColor::Red.on_default().bold())
    .valid(AnsiColor::Green.on_default())
    .invalid(AnsiColor::Yellow.on_default());

#[derive(Parser)]
#[command(
    name = "telar",
    disable_version_flag = true,
    styles = STYLES,
    about = "telar runs an installation: its host, its seats and its trail.",
    after_help = "Instance resolution: docs/reference/cli.md#instance-resolution\n\nExamples:\n  telar status\n  telar show\n  telar status --help"
)]
pub(super) struct Cli {
    #[arg(
        short = 'i',
        long,
        global = true,
        value_name = "INSTANCE",
        value_parser = NonEmptyStringValueParser::new(),
        add = ArgValueCandidates::new(completion::instances),
        help = "Run the verb on this instance"
    )]
    pub(super) instance: Option<String>,
    #[arg(
        long,
        global = true,
        value_enum,
        value_name = "WHEN",
        default_value_t = ColorWhen::Auto,
        help = "Color output"
    )]
    pub(super) color: ColorWhen,
    #[arg(
        short = 'V',
        long,
        short_alias = 'v',
        exclusive = true,
        help = "Print the version"
    )]
    pub(super) version: bool,
    #[command(subcommand)]
    pub(super) verb: Option<Verb>,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum ColorWhen {
    Auto,
    Always,
    Never,
}

impl ColorWhen {
    pub(super) const fn applied_to(self, terminal: ColorChoice) -> ColorChoice {
        match self {
            Self::Auto => terminal,
            Self::Always => ColorChoice::Always,
            Self::Never => ColorChoice::Never,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Text,
    Json,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum CompletionShell {
    Zsh,
    Bash,
    Fish,
}

#[derive(Subcommand)]
pub(super) enum Verb {
    #[command(
        about = "Write telar.config.ts, telar.lock and tsconfig.json",
        after_help = "Examples:\n  telar init @aitoroses/telar-guild\n  telar init ../my-installation"
    )]
    Init {
        #[arg(help = "The installation: a package name or a local path")]
        installation: String,
    },
    #[command(
        about = "Make an instance the active one",
        after_help = "Examples:\n  telar use guild\n  telar use telar"
    )]
    Use {
        #[arg(
            value_name = "INSTANCE",
            add = ArgValueCandidates::new(completion::instances),
            help = "The instance to make active"
        )]
        name: String,
    },
    #[command(
        about = "Print the instance and seat this directory resolves to, and by which rule",
        after_help = "Examples:\n  telar context\n  telar context -i guild"
    )]
    Context,
    #[command(
        about = "Mark an instance paused so host --all skips it",
        after_help = "Examples:\n  telar pause\n  telar pause guild"
    )]
    Pause {
        #[arg(
            value_name = "INSTANCE",
            add = ArgValueCandidates::new(completion::instances),
            help = "The instance to pause; the resolved one when left out"
        )]
        name: Option<String>,
    },
    #[command(
        about = "Clear paused on an instance so host --all runs it",
        after_help = "Examples:\n  telar resume\n  telar resume guild"
    )]
    Resume {
        #[arg(
            value_name = "INSTANCE",
            add = ArgValueCandidates::new(completion::instances),
            help = "The instance to resume; the resolved one when left out"
        )]
        name: Option<String>,
    },
    #[command(
        about = "End every seat, unregister the instance and keep its trail",
        after_help = "Examples:\n  telar retire guild\n  telar retire old-team"
    )]
    Retire {
        #[arg(
            value_name = "INSTANCE",
            add = ArgValueCandidates::new(completion::instances),
            help = "The instance to retire"
        )]
        name: String,
    },
    #[command(
        about = "Pin the installation imports again in telar.lock and refresh their types",
        after_help = "Examples:\n  telar update\n  telar update -i guild"
    )]
    Update,
    #[command(
        about = "Check telar.config.ts, or check all non-paused registered instances",
        after_help = "Examples:\n  telar check\n  telar check --json\n  telar check --all\n  telar check --all --json"
    )]
    Check {
        #[arg(long, help = "Check every non-paused registered instance")]
        all: bool,
        #[arg(long, help = "Print JSON")]
        json: bool,
    },
    #[command(
        about = "Attach interactively to a seat through a surface and release on exit",
        override_usage = "telar attach <seat> [--now] [--surface <id>]",
        after_help = "Examples:\n  telar attach s-000001\n  telar attach s-000001 --now\n  telar attach acme/s-000001 --surface telar.std/surface/terminal/1"
    )]
    Attach(AttachArgs),
    #[command(about = "Ask one question of a closed session in isolation")]
    Interview(super::interview::InterviewArgs),
    #[command(
        about = "Run one installation, or supervise all non-paused registered instances",
        after_help = "Examples:\n  telar host\n  telar host --once\n  telar host --all"
    )]
    Host {
        #[arg(long, help = "Supervise every non-paused registered instance")]
        all: bool,
        #[arg(long, help = "Run one pass and exit")]
        once: bool,
    },
    #[command(
        about = "Case-centred status: your turn, stuck, running, and waiting cases",
        after_help = "Examples:\n  telar status\n  telar status --all-cases\n  telar status --all\n  telar status --since 1d\n  telar status --check\n  telar status --json\n  telar status --surface telar.std/surface/terminal/1 --watch"
    )]
    Status {
        #[arg(long, help = "Show every registered instance")]
        all: bool,
        #[arg(long, help = "Expand all waiting and idle cases in text output")]
        all_cases: bool,
        #[arg(
            long,
            value_name = "DURATION|DATE",
            help = "Count cases opened or ended since a duration or ISO date"
        )]
        since: Option<String>,
        #[arg(
            long,
            help = "Check host and case health and exit 1 if anything is stuck or failing"
        )]
        check: bool,
        #[arg(long, help = "Redraw on trail changes (NDJSON with --json)")]
        watch: bool,
        #[arg(long, help = "Print JSON")]
        json: bool,
        #[arg(
            long,
            value_name = "ID",
            value_parser = clap::builder::NonEmptyStringValueParser::new(),
            conflicts_with_all = ["all", "all_cases", "since", "check", "json"],
            help = "Print one instance's inbox as the installation's surface ID projects it"
        )]
        surface: Option<String>,
    },
    #[command(
        about = "List or run a view the installation declares",
        disable_help_flag = true,
        after_help = "Examples:\n  telar query\n  telar query decisions\n  telar query --all --json decisions"
    )]
    Query {
        #[arg(long, help = "Run the view on every registered instance")]
        all: bool,
        #[command(flatten)]
        query: QueryArgs,
    },
    #[command(
        about = "List cases as a tree or table, with filters, search and field selection",
        after_help = "Examples:\n  telar cases\n  telar cases --closed --since 1d\n  telar cases --waiting-on me --fields case,state,title"
    )]
    Cases {
        #[arg(long, conflicts_with = "all", help = "Only closed or cancelled cases")]
        closed: bool,
        #[arg(long, help = "Show open and closed cases")]
        all: bool,
        #[arg(
            long,
            value_name = "DURATION|DATE",
            help = "Since duration or ISO date"
        )]
        since: Option<String>,
        #[arg(
            long,
            value_name = "PROTOCOL",
            add = ArgValueCandidates::new(completion::protocols),
            help = "Filter by protocol"
        )]
        protocol: Option<String>,
        #[arg(
            long,
            value_name = "STATE",
            add = ArgValueCandidates::new(completion::states),
            help = "Filter by state"
        )]
        state: Option<String>,
        #[arg(
            long,
            value_name = "ROLE|SEAT|me",
            add = ArgValueCandidates::new(completion::waiting_on),
            help = "Filter by waiting role, seat or me"
        )]
        waiting_on: Option<String>,
        #[arg(
            long,
            value_name = "CASE",
            add = ArgValueCompleter::new(CaseCompleter),
            help = "Subtree under <id> or <instance>/<id>"
        )]
        under: Option<String>,
        #[arg(long, help = "Show only stuck cases")]
        stuck: bool,
        #[arg(long, value_name = "N", help = "Max rows (default 50; 0 unlimited)")]
        limit: Option<usize>,
        #[arg(long, help = "Flat list without tree indentation or folding")]
        flat: bool,
        #[arg(long = "match", value_name = "WORDS", help = "Match title words")]
        match_words: Vec<String>,
        #[arg(
            long,
            value_delimiter = ',',
            value_name = "FIELDS",
            add = ArgValueCandidates::new(completion::cases_fields),
            help = "Select fields"
        )]
        fields: Vec<String>,
        #[arg(long, help = "Do not drop columns or cut titles at terminal width")]
        wide: bool,
        #[arg(long, help = "Redraw on trail changes (NDJSON with --json)")]
        watch: bool,
        #[arg(long, help = "Print JSON")]
        json: bool,
    },
    #[command(
        about = "Show one case: title, state, what it waits on, next steps, cost, links, time, children and spec",
        after_help = "Examples:\n  telar case c-000001\n  telar case c-000001 --story\n  telar case c-000001 --data --json"
    )]
    Case {
        #[arg(
            required = true,
            num_args = 1..,
            value_name = "QUERY",
            add = ArgValueCompleter::new(CaseCompleter),
            help = "Case id (<id> or <instance>/<id>) or title words"
        )]
        query: Vec<String>,
        #[arg(
            long,
            conflicts_with = "data",
            help = "Show every event of the case, folded per batch"
        )]
        story: bool,
        #[arg(
            long,
            requires = "story",
            help = "Show every fact, including seat updates"
        )]
        all: bool,
        #[arg(long, help = "Include every data field")]
        data: bool,
        #[arg(
            long,
            value_delimiter = ',',
            value_name = "FIELDS",
            add = ArgValueCandidates::new(completion::case_fields),
            help = "Select fields for text and JSON"
        )]
        fields: Vec<String>,
        #[arg(long, help = "Do not run a pager")]
        no_pager: bool,
        #[arg(
            long,
            help = "Redraw on trail changes and exit 0 when the case ends (NDJSON with --json)"
        )]
        watch: bool,
        #[arg(long, help = "Print JSON")]
        json: bool,
    },
    #[command(
        about = "The seat's debts, optional steps and unread messages",
        after_help = "Examples:\n  telar show\n  telar show --seat s-000001\n  telar show --full\n  telar show --json"
    )]
    Show {
        #[arg(
            long,
            value_name = "SEAT",
            add = ArgValueCandidates::new(completion::seats),
            help = "Show this seat when TELAR_SEAT is not set"
        )]
        seat: Option<String>,
        #[arg(
            long,
            value_delimiter = ',',
            value_name = "FIELDS",
            add = ArgValueCandidates::new(completion::show_fields),
            help = "Select fields for text and JSON"
        )]
        fields: Vec<String>,
        #[arg(long, help = "Include full field values, guides and visible cases")]
        full: bool,
        #[arg(long, help = "Do not run a pager")]
        no_pager: bool,
        #[arg(long, help = "Redraw on changes (NDJSON digest feed with --json)")]
        watch: bool,
        #[arg(long, help = "Print JSON")]
        json: bool,
    },
    #[command(
        about = "Record a read and print the delivered message, even on a repeat read",
        after_help = "Examples:\n  telar read f-000123\n  telar read f-000123 --seat s-000001"
    )]
    Read {
        #[arg(value_parser = parse_message, help = "The message's fact id")]
        message: FactId,
        #[arg(
            long,
            value_name = "SEAT",
            add = ArgValueCandidates::new(completion::seats),
            help = "Read as this seat when TELAR_SEAT is not set"
        )]
        seat: Option<String>,
    },
    #[command(
        about = "Print the draft, or check and submit the file",
        after_help = "Examples:\n  telar answer c-000001\n  telar answer c-000001 answer.json --dry-run\n  telar answer c-000001 answer.json"
    )]
    Answer(AnswerArgs),
    #[command(
        about = "Send the file's message to a role on a case",
        after_help = "Examples:\n  telar send c-000001 message.json\n  telar send c-000001 message.json --as user --dry-run"
    )]
    Send(SendArgs),
    #[command(
        about = "Declare that an open case waits on another case or an observed check",
        after_help = "Examples:\n  telar wait c-000002 --on c-000001 --reason \"needs the first project\"\n  telar wait c-000002 --check ci.green --args '{\"project\":\"alpha\"}'"
    )]
    Wait(WaitArgs),
    #[command(
        about = "Withdraw an open case using the protocol's withdraw rules",
        after_help = "Examples:\n  telar withdraw c-000002 --reason \"no longer needed\"\n  telar withdraw c-000002 --as user --dry-run"
    )]
    Withdraw(WithdrawArgs),
    #[command(
        about = "Ask the User a question from the active seat",
        after_help = "Examples:\n  telar ask 'Which target branch?'\n  telar ask --file question.txt\n  telar ask --json 'Which target branch?'"
    )]
    Ask(AskArgs),
    #[command(
        about = "Answer a question that a seat asked with telar ask",
        after_help = "Examples:\n  telar reply f-000012 'Target main.'\n  telar reply f-000012 --file answer.txt\n  telar -i guild reply f-000012 --json 'Target main.'"
    )]
    Reply(ReplyArgs),
    #[command(
        about = "Pack and verify the installation into <name>.telar.json",
        after_help = "Examples:\n  telar build dist/index.mjs dist/index.d.mts\n  telar build dist/index.mjs dist/index.d.mts --out release"
    )]
    Build(BuildArgs),
    #[command(
        about = "Run the installation's scenarios",
        after_help = "Examples:\n  telar test\n  telar test -i guild"
    )]
    Test,
    #[command(
        about = "Replay the installation's trail",
        after_help = "Examples:\n  telar replay\n  telar replay -i guild"
    )]
    Replay,
    #[command(
        about = "Explore every world the installation's scenarios reach",
        after_help = "Examples:\n  telar explore --depth 4\n  telar explore --depth 6 --max-states 50000"
    )]
    Explore(ExploreArgs),
    #[command(
        about = "Install a telar release after checking and replaying every instance with it",
        after_help = "Examples:\n  telar upgrade 1.5.0\n  telar upgrade 1.6.0"
    )]
    Upgrade {
        #[arg(help = "The release version")]
        version: String,
    },
    #[command(
        about = "Print a shell completion script for zsh, bash, or fish",
        after_help = "Examples:\n  telar completion zsh\n  telar completion bash\n  telar completion fish"
    )]
    Completion {
        #[arg(value_enum, help = "Target shell")]
        shell: CompletionShell,
    },
}

#[derive(clap::Args)]
pub(super) struct AnswerArgs {
    #[arg(
        value_name = "CASE-OR-MESSAGE",
        add = ArgValueCompleter::new(CaseCompleter),
        help = "The case or message to answer"
    )]
    target: String,
    #[arg(help = "JSON file holding the answer, or - for stdin; without it, print the draft")]
    file: Option<String>,
    #[arg(long, help = "Check the answer without submitting it")]
    dry_run: bool,
    #[arg(
        long,
        value_name = "SEAT",
        add = ArgValueCandidates::new(completion::seats),
        help = "Answer as this seat when TELAR_SEAT is not set"
    )]
    seat: Option<String>,
}

impl AnswerArgs {
    pub(super) fn into_seat(self) -> SeatAnswerArgs {
        let mode = match (&self.file, self.dry_run) {
            (None, _) => SeatAnswerMode::PrintDraft,
            (Some(_), true) => SeatAnswerMode::DryRun,
            (Some(_), false) => SeatAnswerMode::Submit,
        };
        SeatAnswerArgs {
            target: self.target,
            payload_file: self.file,
            seat: self.seat,
            mode,
        }
    }
}

fn parse_message(raw: &str) -> Result<FactId, String> {
    FactId::new(raw).map_err(|err| format!("INVALID_MESSAGE: {err}"))
}
