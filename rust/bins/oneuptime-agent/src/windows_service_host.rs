//! The infrastructure agent as a Windows service (#14469).
//!
//! `configure` registers the `oneuptime-infrastructure-agent` service to run
//! `"<program>" run` when Windows starts, as the Go agent's kardianos/service
//! did. The service manager then gives that program 30 seconds to connect to
//! it, and ends one that does not with error 1053 ("The service did not
//! respond to the start or control request in a timely fashion"). So `run`
//! connects first. Started from a console, the connection fails at once with
//! `ERROR_FAILED_SERVICE_CONTROLLER_CONNECT`, and the agent runs in that
//! console as it does everywhere else.
//!
//! Under the service manager the agent:
//! - says it is running, and stops when the service manager asks (`stop`,
//!   an upgrade's installer, Windows shutting down);
//! - writes what it logs to its log file, which `logs` reads: nothing reads
//!   a service's output;
//! - ends a run that failed with a service-specific exit code, which the
//!   recovery actions `configure` sets answer by starting it again after two
//!   minutes, as systemd does on Linux.
//!
//! The commands that manage the service (`configure`, `start`, `stop`,
//! `restart`, `status`, `uninstall`) use the service manager's API, as the Go
//! agent did, rather than `sc.exe`, whose output is text.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use ou_agent::build_default_registry;
use ou_agent::config::resolve_log_path;
use ou_config::EnvSource;
use tokio::sync::watch;
use tracing::error;
use windows_service::service::{
    Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
    ServiceErrorControl, ServiceExitCode, ServiceFailureActions, ServiceFailureResetPeriod,
    ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{
    self, ServiceControlHandlerResult, ServiceStatusHandle,
};
use windows_service::service_dispatcher;
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

use crate::{
    append_rotated_log_bytes, execute_cli, read_log_file_tail, AgentCli, AgentCommand,
    ServiceController, INFRA_SERVICE_NAME, MAX_LOG_FILE_BYTES,
};
use clap::Parser;

/// The program was started from a console, not by the service manager.
const ERROR_FAILED_SERVICE_CONTROLLER_CONNECT: i32 = 1063;
/// No service of that name is registered.
const ERROR_SERVICE_DOES_NOT_EXIST: i32 = 1060;
/// A service of that name is registered already.
const ERROR_SERVICE_EXISTS: i32 = 1073;
/// The service is not running.
const ERROR_SERVICE_NOT_ACTIVE: i32 = 1062;
/// The service is running already.
const ERROR_SERVICE_ALREADY_RUNNING: i32 = 1056;
/// The service cannot take a request now: it is starting or stopping.
const ERROR_SERVICE_CANNOT_ACCEPT_CTRL: i32 = 1061;

/// The name Windows shows for the service.
const SERVICE_DISPLAY_NAME: &str = "OneUptime Infrastructure Agent";

/// The description Windows shows for the service: the Go agent's.
const SERVICE_DESCRIPTION: &str = "The OneUptime Infrastructure Agent is a lightweight, open-source agent that collects system metrics and sends them to the OneUptime platform. It is designed to be easy to configure and use, and to be extensible.";

/// How long after a failure the service manager starts the agent again: two
/// minutes, systemd's `RestartSec` on Linux.
const RESTART_DELAY: Duration = Duration::from_secs(120);

/// How long `start` and `stop` wait for the service to get there, and the
/// service tells the service manager it may take to stop.
const STATE_CHANGE_TIMEOUT: Duration = Duration::from_secs(30);

/// The exit code a run that failed reports, for the recovery actions.
const FAILED_RUN_EXIT_CODE: u32 = 1;

/// Whether the agent the service ran ended without an error.
static SERVICE_SUCCEEDED: OnceLock<bool> = OnceLock::new();

/// Runs the agent as the service, when the service manager started this
/// program: returns its exit code once the service has stopped. `None` when
/// the program was not started as the service, so it runs as a command.
pub fn run_if_started_by_service_manager() -> Option<ExitCode> {
    let args: Vec<OsString> = std::env::args_os().collect();
    // The service runs `run`, so nothing else connects (a command would wait
    // on the service manager for nothing).
    let runs = AgentCli::try_parse_from(&args)
        .is_ok_and(|cli| matches!(cli.command, Some(AgentCommand::Run(_))));
    if !runs {
        return None;
    }
    match service_dispatcher::start(INFRA_SERVICE_NAME, service_main) {
        Ok(()) => Some(match SERVICE_SUCCEEDED.get() {
            Some(true) => ExitCode::SUCCESS,
            _ => ExitCode::FAILURE,
        }),
        Err(windows_service::Error::Winapi(err))
            if err.raw_os_error() == Some(ERROR_FAILED_SERVICE_CONTROLLER_CONNECT) =>
        {
            None
        }
        Err(err) => {
            eprintln!(
                "cannot connect to the Windows service manager: {}",
                describe(&err)
            );
            Some(ExitCode::FAILURE)
        }
    }
}

/// The service's entry point, which the service manager calls on a thread of
/// its own. The arguments it passes are those of a `start` request, which the
/// agent takes none of: it runs with its command line, `run`.
extern "system" fn service_main(_argument_count: u32, _arguments: *mut *mut u16) {
    let succeeded = run_service();
    let _ = SERVICE_SUCCEEDED.set(succeeded);
}

/// Runs the agent under the service manager until it asks the service to
/// stop, or the agent ends; returns whether it ended without an error.
fn run_service() -> bool {
    let env = EnvSource::from_process_env();
    // An environment that cannot be read still says where the log file is,
    // so the error is written there.
    init_log_file_tracing(resolve_log_path(
        env.as_ref().unwrap_or(&EnvSource::default()),
    ));

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let status =
        match service_control_handler::register(INFRA_SERVICE_NAME, move |control| match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                let _ = shutdown_tx.send(true);
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        }) {
            Ok(status) => status,
            Err(err) => {
                error!(error = %describe(&err), "cannot register with the Windows service manager");
                return false;
            }
        };
    report_state(
        status,
        ServiceState::Running,
        ServiceExitCode::NO_ERROR,
        Duration::ZERO,
    );
    let failed = |reason: &str| {
        error!(error = %reason, "oneuptime-agent failed");
        report_state(
            status,
            ServiceState::Stopped,
            ServiceExitCode::ServiceSpecific(FAILED_RUN_EXIT_CODE),
            Duration::ZERO,
        );
        false
    };
    let env = match env {
        Ok(env) => env,
        Err(err) => return failed(&err.to_string()),
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => return failed(&format!("cannot start the agent's runtime: {err}")),
    };
    let succeeded = runtime.block_on(async move {
        // Tell the service manager the service is stopping as soon as it asks.
        let mut asked = shutdown_rx.clone();
        let stopping = tokio::spawn(async move {
            if asked.wait_for(|stop| *stop).await.is_ok() {
                report_state(
                    status,
                    ServiceState::StopPending,
                    ServiceExitCode::NO_ERROR,
                    STATE_CHANGE_TIMEOUT,
                );
            }
        });
        let registry = build_default_registry();
        let controller = WindowsServiceController::from_env(&env);
        let result = execute_cli(
            std::env::args_os(),
            env,
            &controller,
            &registry,
            shutdown_rx,
        )
        .await;
        stopping.abort();
        match result {
            Ok(_) => true,
            Err(err) => {
                error!(error = %err, "oneuptime-agent failed");
                false
            }
        }
    });
    runtime.shutdown_timeout(Duration::from_secs(5));

    let exit_code = if succeeded {
        ServiceExitCode::NO_ERROR
    } else {
        ServiceExitCode::ServiceSpecific(FAILED_RUN_EXIT_CODE)
    };
    report_state(status, ServiceState::Stopped, exit_code, Duration::ZERO);
    succeeded
}

/// Tells the service manager what state the service is in.
fn report_state(
    status: ServiceStatusHandle,
    state: ServiceState,
    exit_code: ServiceExitCode,
    wait_hint: Duration,
) {
    let controls_accepted = if state == ServiceState::Running {
        ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
    } else {
        ServiceControlAccept::empty()
    };
    if let Err(err) = status.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted,
        exit_code,
        checkpoint: 0,
        wait_hint,
        process_id: None,
    }) {
        error!(error = %describe(&err), state = ?state, "cannot tell the Windows service manager the service's state");
    }
}

/// Sends what the agent logs to its log file, rotated at 10 MiB as the
/// `starting` line is: a service's output goes nowhere.
fn init_log_file_tracing(path: PathBuf) {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_ansi(false)
        .with_writer(move || LogFile { path: path.clone() })
        .try_init();
    ou_http_kit::warn_if_nothing_is_checked();
}

/// One event's lines, appended to the log file.
#[derive(Debug)]
struct LogFile {
    path: PathBuf,
}

impl io::Write for LogFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        append_rotated_log_bytes(&self.path, bytes, MAX_LOG_FILE_BYTES)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The Windows service manager, through its API.
#[derive(Debug)]
pub struct WindowsServiceController {
    log_path: PathBuf,
}

impl WindowsServiceController {
    /// The controller for this machine's service manager.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            log_path: resolve_log_path(env),
        }
    }
}

/// An error of the service manager, with the system's own words for it
/// (`windows_service::Error`'s text for a system error has none).
fn describe(err: &windows_service::Error) -> String {
    match err {
        windows_service::Error::Winapi(io) => io.to_string(),
        other => other.to_string(),
    }
}

/// The system error code of a failed call to the service manager.
fn os_error(err: &windows_service::Error) -> Option<i32> {
    match err {
        windows_service::Error::Winapi(io) => io.raw_os_error(),
        _ => None,
    }
}

fn connect(access: ServiceManagerAccess) -> Result<ServiceManager, String> {
    ServiceManager::local_computer(None::<&str>, access).map_err(|err| {
        format!(
            "cannot open the Windows service manager: {} Run the command from an Administrator Command Prompt.",
            describe(&err)
        )
    })
}

fn open(service: &str, access: ServiceAccess) -> Result<Service, String> {
    let manager = connect(ServiceManagerAccess::CONNECT)?;
    manager.open_service(service, access).map_err(|err| {
        if os_error(&err) == Some(ERROR_SERVICE_DOES_NOT_EXIST) {
            format!("the {service} service is not installed: run 'oneuptime-infrastructure-agent configure' first")
        } else {
            format!("cannot open the {service} service: {}", describe(&err))
        }
    })
}

/// What `configure` registers: `"<program>" run`, started with Windows, as
/// the local system account, as the Go agent registered it.
fn service_info(service: &str, exec_path: &Path) -> ServiceInfo {
    ServiceInfo {
        name: OsString::from(service),
        display_name: OsString::from(SERVICE_DISPLAY_NAME),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exec_path.to_path_buf(),
        launch_arguments: vec![OsString::from("run")],
        dependencies: Vec::new(),
        account_name: None,
        account_password: None,
    }
}

/// Waits until the service is in `wanted`, or has stopped on the way there.
fn wait_for(service: &Service, name: &str, wanted: ServiceState) -> Result<ServiceStatus, String> {
    let deadline = Instant::now() + STATE_CHANGE_TIMEOUT;
    loop {
        let status = service
            .query_status()
            .map_err(|err| format!("cannot read the {name} service's state: {}", describe(&err)))?;
        if status.current_state == wanted {
            return Ok(status);
        }
        if wanted == ServiceState::Running && status.current_state == ServiceState::Stopped {
            return Err(format!(
                "the {name} service stopped as it started ({}): its log may say why",
                describe_exit_code(&status.exit_code)
            ));
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the {name} service is still {:?} after {} seconds",
                status.current_state,
                STATE_CHANGE_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Asks the service to stop, unless it has, and waits until it has: a
/// service that is starting or stopping cannot take the request, and is
/// waited for too.
fn stop_and_wait(service: &Service, name: &str) -> Result<(), String> {
    if let Err(err) = service.stop() {
        let code = os_error(&err);
        if code != Some(ERROR_SERVICE_NOT_ACTIVE) && code != Some(ERROR_SERVICE_CANNOT_ACCEPT_CTRL)
        {
            return Err(format!(
                "cannot stop the {name} service: {}",
                describe(&err)
            ));
        }
    }
    wait_for(service, name, ServiceState::Stopped).map(drop)
}

fn describe_exit_code(exit_code: &ServiceExitCode) -> String {
    match exit_code {
        ServiceExitCode::Win32(code) => {
            format!("{}", io::Error::from_raw_os_error(*code as i32))
        }
        ServiceExitCode::ServiceSpecific(code) => format!("exit code {code}"),
    }
}

impl ServiceController for WindowsServiceController {
    fn install(&self, service: &str, exec_path: &Path) -> Result<String, String> {
        let manager =
            connect(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
        let info = service_info(service, exec_path);
        let access =
            ServiceAccess::QUERY_STATUS | ServiceAccess::CHANGE_CONFIG | ServiceAccess::START;
        let (registered, verb) = match manager.create_service(&info, access) {
            Ok(registered) => (registered, "installed"),
            // Configured before: the service runs this program, with the
            // settings just saved, from now on.
            Err(err) if os_error(&err) == Some(ERROR_SERVICE_EXISTS) => {
                let registered = manager.open_service(service, access).map_err(|err| {
                    format!("cannot open the {service} service: {}", describe(&err))
                })?;
                registered.change_config(&info).map_err(|err| {
                    format!("cannot update the {service} service: {}", describe(&err))
                })?;
                (registered, "updated")
            }
            Err(err) => {
                return Err(format!(
                    "cannot install the {service} service: {}",
                    describe(&err)
                ))
            }
        };
        registered
            .set_description(SERVICE_DESCRIPTION)
            .map_err(|err| format!("cannot describe the {service} service: {}", describe(&err)))?;
        // Started again two minutes after any failure: a crash, or a run
        // that ended in an error (the agent reports an exit code then).
        registered
            .update_failure_actions(ServiceFailureActions {
                reset_period: ServiceFailureResetPeriod::After(Duration::ZERO),
                reboot_msg: None,
                command: None,
                actions: Some(vec![
                    ServiceAction {
                        action_type: ServiceActionType::Restart,
                        delay: RESTART_DELAY,
                    };
                    3
                ]),
            })
            .map_err(|err| {
                format!(
                    "cannot set the {service} service's recovery: {}",
                    describe(&err)
                )
            })?;
        registered
            .set_failure_actions_on_non_crash_failures(true)
            .map_err(|err| {
                format!(
                    "cannot set the {service} service's recovery: {}",
                    describe(&err)
                )
            })?;
        Ok(format!("{verb} Windows service {service}"))
    }

    // `configure` registers the service to start with Windows, and nothing
    // the agent does changes that.
    fn enable(&self, service: &str) -> Result<String, String> {
        open(service, ServiceAccess::QUERY_STATUS)?;
        Ok(format!("{service} starts with Windows"))
    }

    fn start(&self, service: &str) -> Result<String, String> {
        let registered = open(service, ServiceAccess::QUERY_STATUS | ServiceAccess::START)?;
        if let Err(err) = registered.start::<&str>(&[]) {
            if os_error(&err) != Some(ERROR_SERVICE_ALREADY_RUNNING) {
                return Err(format!(
                    "cannot start the {service} service: {}",
                    describe(&err)
                ));
            }
        }
        wait_for(&registered, service, ServiceState::Running)?;
        Ok(format!("started Windows service {service}"))
    }

    fn stop(&self, service: &str) -> Result<String, String> {
        let registered = open(service, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP)?;
        stop_and_wait(&registered, service)?;
        Ok(format!("stopped Windows service {service}"))
    }

    fn restart(&self, service: &str) -> Result<String, String> {
        self.stop(service)?;
        self.start(service)
    }

    // Nothing disables the service but `uninstall`, which removes it.
    fn disable(&self, service: &str) -> Result<String, String> {
        Err(format!(
            "the {service} service is not disabled on Windows: 'oneuptime-infrastructure-agent uninstall' removes it"
        ))
    }

    fn uninstall(&self, service: &str) -> Result<String, String> {
        let manager = connect(ServiceManagerAccess::CONNECT)?;
        let registered = match manager.open_service(
            service,
            ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
        ) {
            Ok(registered) => registered,
            Err(err) if os_error(&err) == Some(ERROR_SERVICE_DOES_NOT_EXIST) => {
                return Ok("service not present".to_string())
            }
            Err(err) => {
                return Err(format!(
                    "cannot open the {service} service: {}",
                    describe(&err)
                ))
            }
        };
        stop_and_wait(&registered, service)?;
        registered
            .delete()
            .map_err(|err| format!("cannot remove the {service} service: {}", describe(&err)))?;
        Ok(format!("removed Windows service {service}"))
    }

    fn status(&self, service: &str) -> Result<String, String> {
        let registered = open(service, ServiceAccess::QUERY_STATUS)?;
        let status = registered.query_status().map_err(|err| {
            format!(
                "cannot read the {service} service's state: {}",
                describe(&err)
            )
        })?;
        Ok(match status.current_state {
            ServiceState::Running => "running",
            ServiceState::Stopped => "stopped",
            ServiceState::StartPending => "start pending",
            ServiceState::StopPending => "stop pending",
            ServiceState::Paused => "paused",
            ServiceState::PausePending => "pause pending",
            ServiceState::ContinuePending => "continue pending",
        }
        .to_string())
    }

    fn logs(&self, _service: &str, lines: usize, _follow: bool) -> Result<String, String> {
        if self.log_path.exists() {
            read_log_file_tail(&self.log_path, lines)
        } else {
            Err(format!("No log file found at {}", self.log_path.display()))
        }
    }
}
