#![windows_subsystem = "windows"]

mod config;
mod instance;
mod renderer;
mod telemetry;
mod ui;

use instance::{
    execute_cli, parse_cli_args, signal_event, AcquireResult, CliCommand, InstanceGuard,
    SUMMON_EVENT_NAME,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = parse_cli_args(&args);

    match cmd {
        CliCommand::Run => match InstanceGuard::acquire() {
            AcquireResult::Primary(guard) => {
                let code = ui::run_gui(guard);
                std::process::exit(code);
            }
            AcquireResult::AlreadyRunning => {
                let _ = signal_event(SUMMON_EVENT_NAME);
                std::process::exit(0);
            }
            AcquireResult::Failed(_) => {
                std::process::exit(1);
            }
        },
        other => {
            let code = execute_cli(other);
            std::process::exit(code);
        }
    }
}
