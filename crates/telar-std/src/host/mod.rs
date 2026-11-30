mod lib;

pub use self::lib::{
    BbProjection, BbSpawnSpec, ClaudeCodeRunner, ClaudeTurnResult, ClaudeTurnSpec, HostStdError,
    LocalSeatState, NudgePhase, PassOutcome, SeatAddress, SeatCli, SeatRunnerKind, SeatWork,
    TELAR_SEAT_ENV, TellKind, ThreadSnapshot, ThreadStatus, ToldRecord, decide_pass, nudge_prompt,
    short_digest, start_prompt,
};
