use super::{SeatPassCtx, attach_local_stuck_replies, current_telar_bin};
use telar_std::host::{
    SeatAddress, SeatCli, WakeKind, fresh_session_kind, start_prompt, turn_prompt,
};

pub(super) fn build_initial_prompt(
    ctx: &mut SeatPassCtx<'_>,
    digest: &str,
    kind: WakeKind,
) -> Result<String, String> {
    build_prompt(
        ctx,
        fresh_session_kind(kind, &ctx.seat.work),
        digest,
        PromptStage::Initial,
    )
}

pub(super) fn build_followup_prompt(
    ctx: &mut SeatPassCtx<'_>,
    kind: WakeKind,
    digest: &str,
) -> Result<String, String> {
    build_prompt(ctx, kind, digest, PromptStage::Followup)
}

#[derive(Clone, Copy)]
enum PromptStage {
    Initial,
    Followup,
}

fn build_prompt(
    ctx: &mut SeatPassCtx<'_>,
    kind: WakeKind,
    digest: &str,
    stage: PromptStage,
) -> Result<String, String> {
    let initial = matches!(stage, PromptStage::Initial);
    let addr = SeatAddress {
        installation: ctx.config.name.clone(),
        seat: ctx.seat.id.clone(),
    };
    let telar_bin = current_telar_bin()?;
    let cli = SeatCli {
        addr: &addr,
        telar_bin: &telar_bin,
    };
    let unread = attach_local_stuck_replies(
        ctx.home,
        ctx.trail.engine.store(),
        &ctx.seat.unread_lines,
        &mut ctx.notes,
    );
    let mut prompt = if initial {
        format!("{}\n\n", start_prompt(cli))
    } else {
        String::new()
    };
    prompt.push_str(&turn_prompt(
        cli,
        kind,
        digest,
        &ctx.seat.debt_lines,
        &unread,
    ));
    if let Some(guide) = ctx.config.role_guide(&ctx.seat.role) {
        prompt.push_str("\n\nRole instructions for ");
        prompt.push_str(&ctx.seat.role);
        prompt.push('\n');
        if let Some((summary, _)) = guide
            .split_once("\n\n")
            .filter(|(s, _)| !initial && !s.is_empty())
        {
            prompt.push_str(summary);
            prompt.push_str("\nFor the complete role guide run telar show --full.");
        } else {
            prompt.push_str(&guide);
        }
    }
    Ok(prompt)
}
