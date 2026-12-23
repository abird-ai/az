use std::process::ExitCode;

use az_cli::fleet::cli::Invocation;
use az_cli::fleet::environment::{Environment, configure_github_nix_access};
use az_cli::fleet::forced_command::hydrate_arguments;
use az_cli::fleet::runtime::{RuntimeConfig, run};
use az_cli::progress::command_reporter;

fn main() -> ExitCode {
    // Restore the terminal and release the live region on every exit path:
    // the guard covers a normal return, and its panic hook covers unwinding.
    let _terminal = az_cli::progress::guard_terminal_exit();
    match dispatch() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if let Some(interrupted) = error.downcast_ref::<az_cli::fleet::signal::Interrupted>() {
                return ExitCode::from(interrupted.status() as u8);
            }
            if az_cli::fleet::presentation::take_failure_presented() {
                return ExitCode::FAILURE;
            }
            command_reporter().fail_active("Command stopped", &format!("{error:#}"));
            az_cli::fleet::runtime::failure_exit_code(&error)
        }
    }
}

fn dispatch() -> anyhow::Result<()> {
    let mut runtime = RuntimeConfig::from_environment()?;
    az_cli::fleet::inventory_overlay::validate_public_environment()?;
    configure_github_nix_access()?;
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let original_command = std::env::var("SSH_ORIGINAL_COMMAND").ok();
    let request = hydrate_arguments(&arguments, original_command.as_deref())?;
    if let Some(result) =
        az_cli::fleet::build_backend::agent::commands::dispatch(&request.arguments)
    {
        return result;
    }
    runtime.repo_reexec_arguments = request.arguments.clone();
    let invocation =
        Invocation::parse_legacy_with_environment(request.arguments, &Environment::current())?;
    run(invocation, runtime)
}
