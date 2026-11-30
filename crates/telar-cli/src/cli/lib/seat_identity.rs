use super::config::load_installation_name_from_cwd;
use super::draft::{TrailMode, open_trail_from};
use super::home::{CliEnv, InstallationHome, read_env};
use super::plugins::InstallationSource;
use super::refusal::{cli_refusal, render_refusal};
use telar_core::seat::SeatId;
use telar_std::host::SeatAddress;

pub(super) fn resolve_seat_address(cli_env: &CliEnv) -> Result<Option<SeatAddress>, String> {
    if let Some(addr) = cli_env.seat_address()? {
        return Ok(Some(addr));
    }
    interim_seat_by_identity_in_cwd_instance(cli_env)
}

fn interim_seat_by_identity_in_cwd_instance(
    cli_env: &CliEnv,
) -> Result<Option<SeatAddress>, String> {
    let Ok(name) = load_installation_name_from_cwd() else {
        return Ok(None);
    };
    let home = InstallationHome::resolve(&name, cli_env)?;
    if !home.has_trail() {
        return Ok(None);
    }
    let opened = open_trail_from(
        &home.trail_path_str()?,
        TrailMode::ReadOnly,
        InstallationSource::Cwd,
    )?;
    let seats = opened.engine.seats_with_identity(|identity| {
        read_env(identity.env.as_str()).as_deref() == Some(identity.value.as_str())
    });
    match seats.as_slice() {
        [] => Ok(None),
        [seat] => Ok(Some(SeatAddress {
            installation: name,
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
