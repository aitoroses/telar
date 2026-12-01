use super::context::Context;
use super::draft::{TrailMode, open_trail_from};
use super::home::{CliEnv, InstallationHome, read_env};
use super::plugins::InstallationSource;
use super::refusal::{cli_refusal, render_refusal};
use telar_core::seat::SeatId;
use telar_std::host::SeatAddress;

pub(super) fn with_identity_seat(context: Context, cli_env: &CliEnv) -> Result<Context, String> {
    if context.seat().is_some() {
        return Ok(context);
    }
    let home = context.home(cli_env).map_err(|r| render_refusal(&r))?;
    Ok(interim_seat_by_identity_in_context_instance(&home)?.map_or(context, Context::Seat))
}

fn interim_seat_by_identity_in_context_instance(
    home: &InstallationHome,
) -> Result<Option<SeatAddress>, String> {
    if !home.has_trail() {
        return Ok(None);
    }
    let config_dir = home.read_config_dir()?;
    let source = config_dir
        .as_deref()
        .map_or(InstallationSource::None, InstallationSource::Dir);
    let opened = open_trail_from(&home.trail_path_str()?, TrailMode::ReadOnly, source)?;
    let seats = opened.engine.seats_with_identity(|identity| {
        read_env(identity.env.as_str()).as_deref() == Some(identity.value.as_str())
    });
    let name = &home.name;
    match seats.as_slice() {
        [] => Ok(None),
        [seat] => Ok(Some(SeatAddress {
            installation: name.clone(),
            seat: seat.as_str().to_owned(),
        })),
        many => {
            let ids: Vec<&str> = many.iter().map(SeatId::as_str).collect();
            Err(render_refusal(&cli_refusal(
                "AMBIGUOUS_SEAT",
                format!(
                    "seats {} of installation {name} all declared this environment's identity",
                    ids.join(", ")
                ),
                format!("Set TELAR_SEAT={name}/<seat> to pick one of them."),
            )))
        }
    }
}
