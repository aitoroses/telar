use super::Streams;
use super::context::refuse_seat_host;
use super::exe_watch::split_file;
use super::home::{
    CliEnv, InstallationHome, LastPassRecord, RegisteredEntry, TRAIL_FILE, files_for_dir,
};
use super::host::mint_clock_power;
use super::host_runner::granted_process;
use super::refusal::{cli_refusal, render_refusal};
use super::release::{download_https, telar_cache};
use core::time::Duration;
use std::env;
use std::io::{self, Write};
use std::path::PathBuf;
use telar_core::case::Refusal;
use telar_core::protocol::sha256_bytes_hex;
use telar_core::world::Clock;
use telar_powers::clock::ClockPower;
use telar_powers::files::{FilesError, FilesPower};
use telar_powers::process::{CommandOutput, CommandRequest, ExitCode};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const BINARY_BODY_BYTES: usize = 256 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const CHILD_TIMEOUT: Duration = Duration::from_secs(120);
const HOST_PASS_WAIT_MS: i64 = 120_000;
const HOST_PASS_POLL: Duration = Duration::from_secs(1);

type CachedAsset = (Vec<u8>, PathBuf);

enum Installed {
    Already,
    Swapped {
        version: String,
        bin: PathBuf,
        watch: HostWatch,
    },
}

struct HostWatch {
    clock: ClockPower,
    swapped_at: i64,
    hosts: Vec<InstallationHome>,
}

pub(super) fn cmd_upgrade<O: Write, E: Write>(
    raw: &str,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let (version, bin, watch) = match install(raw, cli_env) {
        Ok(Installed::Already) => {
            writeln!(streams.out, "telar {CURRENT} is already installed")?;
            return Ok(ExitCode::SUCCESS);
        }
        Ok(Installed::Swapped {
            version,
            bin,
            watch,
        }) => (version, bin, watch),
        Err(refusal) => return refused(streams.err, &refusal),
    };
    writeln!(
        streams.out,
        "INSTALLED telar {version} at {}",
        bin.display()
    )?;
    match wait_for_host_pass(&version, &watch) {
        Ok(true) => writeln!(streams.out, "UPGRADED {CURRENT} -> {version}")?,
        Ok(false) => writeln!(
            streams.out,
            "UPGRADED {CURRENT} -> {version}; no host is running"
        )?,
        Err(refusal) => return refused(streams.err, &refusal),
    }
    Ok(ExitCode::SUCCESS)
}

fn refused(err: &mut impl Write, refusal: &Refusal) -> io::Result<ExitCode> {
    writeln!(err, "{}", render_refusal(refusal))?;
    Ok(ExitCode::from(1))
}

fn install(raw: &str, cli_env: &CliEnv) -> Result<Installed, Refusal> {
    refuse_seat_host(cli_env, "upgrade")?;
    let version = parse_version(raw)?;
    if version == CURRENT {
        return Ok(Installed::Already);
    }
    let new_bin = fetch_release(&version, release_target()?)?;
    let probe = run(&new_bin, &[String::from("--version")])
        .map_err(|msg| refusal("UPGRADE_VERSION_MISMATCH", msg))?;
    if probe.exit_code() != 0 || probe.stdout().trim() != format!("telar {version}") {
        return Err(refusal(
            "UPGRADE_VERSION_MISMATCH",
            format!(
                "the v{version} release binary's --version exited {} and printed {:?}",
                probe.exit_code(),
                probe.stdout().trim()
            ),
        ));
    }
    check_instances(&new_bin, &version, cli_env)?;
    let hosts = running_hosts(cli_env)?;
    let (bin, watch) = swap_and_watch(hosts, || swap(&new_bin))?;
    Ok(Installed::Swapped {
        version,
        bin,
        watch,
    })
}

fn parse_version(raw: &str) -> Result<String, Refusal> {
    let version = raw.strip_prefix('v').unwrap_or(raw);
    let valid = version.starts_with(|c: char| c.is_ascii_digit())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'));
    if valid {
        Ok(version.to_owned())
    } else {
        Err(cli_refusal(
            "UPGRADE_INVALID_VERSION",
            format!("{raw:?} is not a release version"),
            "Name a released version, for example telar upgrade 0.16.0.",
        ))
    }
}

fn release_target() -> Result<&'static str, Refusal> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Ok("aarch64-apple-darwin")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Ok("x86_64-unknown-linux-musl")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Ok("aarch64-unknown-linux-musl")
    } else {
        Err(cli_refusal(
            "UPGRADE_UNSUPPORTED_TARGET",
            "telar publishes no release binary for this platform",
            "Build telar from source for this platform.",
        ))
    }
}

fn fetch_release(version: &str, target: &str) -> Result<String, Refusal> {
    let tag = format!("v{version}");
    let asset = format!("telar-{target}.tar.gz");
    let (tarball, tarball_path) = cached_asset(&tag, &asset)?;
    let (sums, _) = cached_asset(&tag, &format!("{asset}.sha256"))?;
    let expected = String::from_utf8_lossy(&sums);
    let expected = expected.split_whitespace().next().unwrap_or_default();
    let actual = sha256_bytes_hex(&tarball);
    if actual != expected {
        return Err(refusal(
            "UPGRADE_CHECKSUM",
            format!(
                "{asset} has sha256 {actual}, but its .sha256 says {expected:?}; remove {} and run telar upgrade again",
                tarball_path.display()
            ),
        ));
    }
    let (files, unpacked) = cache(&[&tag, "unpacked"])?;
    let dir = files
        .ensure_subroot(&unpacked)
        .map_err(|e| refusal("UPGRADE_UNPACK", e.to_string()))?;
    let dir = path_str(dir)?;
    let tar_args = ["-xzf", &path_str(tarball_path)?, "-C", &dir, "telar"].map(String::from);
    let out = run("tar", &tar_args).map_err(|msg| refusal("UPGRADE_UNPACK", msg))?;
    if out.exit_code() != 0 {
        return Err(refusal("UPGRADE_UNPACK", out.stderr().trim().to_owned()));
    }
    Ok(format!("{dir}/telar"))
}

fn cached_asset(tag: &str, asset: &str) -> Result<CachedAsset, Refusal> {
    let (files, relative) = cache(&[tag, asset])?;
    let path = files.root().join(&relative);
    let fail = |e: FilesError| refusal("UPGRADE_DOWNLOAD", e.to_string());
    match files.read_bytes(&relative) {
        Ok(bytes) => return Ok((bytes, path)),
        Err(FilesError::NotFound { .. }) => {}
        Err(error) => return Err(fail(error)),
    }
    let url = format!("{REPOSITORY}/releases/download/{tag}/{asset}");
    let bytes = download_https(&url, BINARY_BODY_BYTES, DOWNLOAD_TIMEOUT)
        .map_err(|msg| refusal("UPGRADE_DOWNLOAD", format!("{url}: {msg}")))?;
    files.write_new_bytes(&relative, &bytes).map_err(fail)?;
    Ok((bytes, path))
}

fn cache(parts: &[&str]) -> Result<(FilesPower, String), Refusal> {
    let parts: Vec<&str> = ["releases", "telar"]
        .into_iter()
        .chain(parts.iter().copied())
        .collect();
    telar_cache(&parts).map_err(|msg| refusal("UPGRADE_DOWNLOAD", msg))
}

fn check_instances(new_bin: &str, version: &str, cli_env: &CliEnv) -> Result<(), Refusal> {
    let check = run(new_bin, &[String::from("check"), String::from("--all")])
        .map_err(|msg| refusal("UPGRADE_CHECK_FAILED", msg))?;
    if check.exit_code() != 0 {
        return Err(refusal(
            "UPGRADE_CHECK_FAILED",
            format!(
                "telar {version} check --all failed: {}",
                output_text(&check)
            ),
        ));
    }
    let entries = InstallationHome::list_registered(cli_env)
        .map_err(|msg| refusal("UPGRADE_REPLAY_FAILED", msg))?;
    for entry in entries {
        let RegisteredEntry::Valid(reg) = entry else {
            continue;
        };
        let has_trail = reg
            .home
            .share_files()
            .and_then(|files| files.exists(TRAIL_FILE).map_err(|e| e.to_string()))
            .map_err(|msg| refusal("UPGRADE_REPLAY_FAILED", msg))?;
        if !has_trail {
            continue;
        }
        let args = ["-i", reg.home.name.as_str(), "replay"].map(String::from);
        let replay = run(new_bin, &args).map_err(|msg| refusal("UPGRADE_REPLAY_FAILED", msg))?;
        if replay.exit_code() != 0 {
            return Err(refusal(
                "UPGRADE_REPLAY_FAILED",
                format!(
                    "telar {version} replay of {} failed: {}",
                    reg.home.name,
                    output_text(&replay)
                ),
            ));
        }
    }
    Ok(())
}

fn swap(new_bin: &str) -> Result<PathBuf, Refusal> {
    let fail = |msg: String| refusal("UPGRADE_SWAP", msg);
    let exe = env::current_exe().map_err(|e| fail(e.to_string()))?;
    let (dir, name) = split_file(&exe).map_err(fail)?;
    let bin = files_for_dir(&dir)
        .map_err(fail)?
        .real_path(&name)
        .map_err(|e| fail(e.to_string()))?;
    let (source_dir, source_name) = split_file(&PathBuf::from(new_bin)).map_err(fail)?;
    let bytes = files_for_dir(&source_dir)
        .map_err(fail)?
        .read_bytes(&source_name)
        .map_err(|e| fail(e.to_string()))?;
    let (bin_dir, bin_name) = split_file(&bin).map_err(fail)?;
    files_for_dir(&bin_dir)
        .map_err(fail)?
        .replace_executable(&bin_name, &bytes)
        .map_err(|e| fail(e.to_string()))?;
    Ok(bin)
}

fn running_hosts(cli_env: &CliEnv) -> Result<Vec<InstallationHome>, Refusal> {
    let fail = |msg: String| refusal("UPGRADE_SWAP", msg);
    let mut hosts = Vec::new();
    for entry in InstallationHome::list_registered(cli_env).map_err(fail)? {
        let RegisteredEntry::Valid(reg) = entry else {
            continue;
        };
        let running = reg.home.is_host_running().map_err(|msg| {
            fail(format!(
                "cannot tell whether the host of {} is running: {msg}",
                reg.home.name
            ))
        })?;
        if running {
            hosts.push(reg.home);
        }
    }
    Ok(hosts)
}

fn swap_and_watch(
    hosts: Vec<InstallationHome>,
    swap: impl FnOnce() -> Result<PathBuf, Refusal>,
) -> Result<(PathBuf, HostWatch), Refusal> {
    let clock = mint_clock_power().map_err(|msg| refusal("UPGRADE_SWAP", msg))?;
    let bin = swap()?;
    let swapped_at = clock.now_utc_ms().as_i64();
    Ok((
        bin,
        HostWatch {
            clock,
            swapped_at,
            hosts,
        },
    ))
}

fn wait_for_host_pass(version: &str, watch: &HostWatch) -> Result<bool, Refusal> {
    if watch.hosts.is_empty() {
        return Ok(false);
    }
    let deadline = watch.swapped_at.saturating_add(HOST_PASS_WAIT_MS);
    let waiting = || -> Vec<&str> {
        watch
            .hosts
            .iter()
            .filter(|home| {
                !passed_after(
                    home.read_last_pass().ok().flatten(),
                    version,
                    watch.swapped_at,
                )
            })
            .map(|home| home.name.as_str())
            .collect()
    };
    while watch.clock.now_utc_ms().as_i64() < deadline {
        if waiting().is_empty() {
            return Ok(true);
        }
        watch.clock.wait_interval(HOST_PASS_POLL);
    }
    Err(refusal(
        "UPGRADE_NO_HOST_PASS",
        format!(
            "installed, but no host pass by {version} since the swap for {}; is the host running?",
            waiting().join(", ")
        ),
    ))
}

fn passed_after(record: Option<LastPassRecord>, version: &str, swapped_at: i64) -> bool {
    record.is_some_and(|record| {
        record.last_pass_at > swapped_at && record.version.as_deref() == Some(version)
    })
}

fn run(executable: &str, args: &[String]) -> Result<CommandOutput, String> {
    let power = granted_process(executable, args)?;
    let req = CommandRequest::new(executable, args.to_vec()).with_timeout(CHILD_TIMEOUT);
    power.run_command(&req).map_err(|e| e.to_string())
}

fn output_text(out: &CommandOutput) -> String {
    format!("{}{}", out.stdout(), out.stderr())
        .trim()
        .to_owned()
}

fn path_str(path: PathBuf) -> Result<String, Refusal> {
    path.into_os_string()
        .into_string()
        .map_err(|_path| refusal("UPGRADE_UNPACK", String::from("non-UTF-8 path")))
}

fn refusal(code: &'static str, message: String) -> Refusal {
    let fix = match code {
        "UPGRADE_CHECK_FAILED" => {
            "Fix the named instance, or pause it with telar pause <instance>, then run telar upgrade again. Nothing was installed."
        }
        "UPGRADE_REPLAY_FAILED" => {
            "Fix the named instance's trail, or retire it with telar retire <instance>, then run telar upgrade again. Nothing was installed."
        }
        "UPGRADE_NO_HOST_PASS" => {
            "Start the host (telar host --all) or check its log; the new binary is installed."
        }
        _ => "Nothing was installed. Fix the cause and run telar upgrade again.",
    };
    cli_refusal(code, message, fix)
}

#[cfg(test)]
mod tests {
    use super::{LastPassRecord, mint_clock_power, passed_after, swap_and_watch};
    use std::path::PathBuf;
    use telar_core::world::Clock;

    fn record(last_pass_at: i64, version: Option<&str>) -> LastPassRecord {
        LastPassRecord {
            last_pass_at,
            version: version.map(str::to_owned),
        }
    }

    #[test]
    fn only_a_pass_by_the_target_version_after_the_swap_confirms() {
        let confirms = |at, version| passed_after(Some(record(at, version)), "9.9.9", 100);
        assert!(confirms(101, Some("9.9.9")));
        assert!(!confirms(1, Some("9.9.9")));
        assert!(!confirms(100, Some("9.9.9")));
        assert!(!confirms(101, Some("9.9.8")));
        assert!(!confirms(101, None));
        assert!(!passed_after(None, "9.9.9", 100));
    }

    #[test]
    fn a_target_pass_written_before_the_rename_returns_does_not_confirm() {
        let clock = mint_clock_power().unwrap();
        let now = || clock.now_utc_ms().as_i64();
        let mut pass_at = 0;
        let (_, watch) = swap_and_watch(Vec::new(), || {
            let staged = now();
            while now() <= staged {}
            pass_at = now();
            Ok(PathBuf::from("bin"))
        })
        .unwrap();
        assert!(!passed_after(
            Some(record(pass_at, Some("9.9.9"))),
            "9.9.9",
            watch.swapped_at
        ));
    }
}
