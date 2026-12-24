//! Asks Windows for what a report needs: its API and its registry, and its management classes (WMI) for what those do
//! not tell. What is broken on a server leaves out its own part of the report only.

use super::shared::{Questions, Sender};
use super::windows_host::{
    next_load, unix_ms, Answers, CpuTimes, Edition, Memory, Process, Volume, WindowsHost,
};
use super::*;
use serde::de::DeserializeOwned;
use winsafe::{co, RegistryValue, SysResult, TokenInfo, HKEY, HPROCESS, HPROCESSLIST};
use wmi::WMIConnection;

/// How long Windows may take to answer.
const ANSWER_LIMIT: Duration = Duration::from_secs(10);

/// How long a volume may take, and another server that knows the name of a user. Either may be gone.
const REMOTE_LIMIT: Duration = Duration::from_secs(5);

/// How often the queue of the processors is read for the load averages.
const LOAD_INTERVAL: Duration = Duration::from_secs(5);

const CIMV2: &str = "ROOT\\CIMV2";
const NETWORK: &str = "ROOT\\StandardCimv2";

/// Puts an answer into its place.
type Fill = Box<dyn FnOnce(&mut Answers) + Send>;

/// A question by its name in the log.
type Question = (&'static str, fn() -> Result<Fill, String>);

/// What the processors did since Windows started.
const PROCESSOR_QUESTIONS: [Question; 2] = [
    ("the time of the processors", || {
        let (idle, kernel, user) = winsafe::GetSystemTimes().map_err(text)?;
        let times = CpuTimes {
            idle: idle.into(),
            kernel: kernel.into(),
            user: user.into(),
        };
        Ok(Box::new(move |answers| answers.cpu_times = Some(times)))
    }),
    ("the counters of each processor", || {
        rows(
            CIMV2,
            "SELECT Name, PercentIdleTime, PercentInterruptTime, PercentDPCTime, Timestamp_Sys100NS \
             FROM Win32_PerfRawData_Counters_ProcessorInformation",
            |answers, rows| answers.processors = rows,
        )
    }),
];

const QUESTIONS: [Question; 12] = [
    ("the host name", || {
        let key = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters";
        let hostname = registry_text(key, "Hostname")?;
        Ok(Box::new(move |answers| answers.hostname = hostname))
    }),
    ("the id of the machine", || {
        let id = registry_text(r"SOFTWARE\Microsoft\Cryptography", "MachineGuid")?;
        Ok(Box::new(move |answers| answers.machine_id = id))
    }),
    ("the edition of Windows", || {
        let edition = edition()?;
        Ok(Box::new(move |answers| answers.edition = Some(edition)))
    }),
    ("the size of the memory", || {
        let memory = winsafe::GlobalMemoryStatusEx().map_err(text)?;
        let memory = Memory {
            total: memory.ullTotalPhys,
            available: memory.ullAvailPhys,
        };
        Ok(Box::new(move |answers| answers.memory = Some(memory)))
    }),
    ("the page files", || {
        rows(
            CIMV2,
            "SELECT AllocatedBaseSize, CurrentUsage FROM Win32_PageFileUsage",
            |answers, rows| answers.page_files = rows,
        )
    }),
    ("the folders volumes are mounted in", || {
        rows(
            CIMV2,
            "SELECT Directory FROM Win32_MountPoint",
            |answers, rows| answers.mount_points = rows,
        )
    }),
    ("the counters of the disks", || {
        rows(
            CIMV2,
            "SELECT Name, DiskReadBytesPersec, DiskWriteBytesPersec, DiskReadsPersec, DiskWritesPersec \
             FROM Win32_PerfRawData_PerfDisk_LogicalDisk",
            |answers, rows| answers.disk_counters = rows,
        )
    }),
    ("the list of processes", || {
        let processes = processes().map_err(text)?;
        Ok(Box::new(move |answers| answers.processes = processes))
    }),
    ("the command lines", || {
        rows(
            CIMV2,
            "SELECT ProcessId, CommandLine FROM Win32_Process",
            |answers, rows| answers.command_lines = rows,
        )
    }),
    ("the network adapters", || {
        let connection = WMIConnection::with_namespace_path(NETWORK).map_err(text)?;
        let shown = connection
            .raw_query("SELECT Name FROM MSFT_NetAdapter WHERE Hidden = FALSE")
            .map_err(text)?;
        let adapters = connection
            .raw_query("SELECT * FROM MSFT_NetAdapterStatisticsSettingData")
            .map_err(text)?;
        Ok(Box::new(move |answers| {
            answers.shown_adapters = shown;
            answers.adapters = Some(adapters);
        }))
    }),
    ("the connections", || {
        rows(
            NETWORK,
            "SELECT State FROM MSFT_NetTCPConnection",
            |answers, rows| answers.connections = rows,
        )
    }),
    ("the sockets of UDP", || {
        rows(
            NETWORK,
            "SELECT LocalPort FROM MSFT_NetUDPEndpoint",
            |answers, rows| answers.udp_sockets = rows,
        )
    }),
];

/// The server the agent runs on.
pub(super) static THIS_HOST: LazyLock<ThisHost> = LazyLock::new(ThisHost::default);

#[derive(Default)]
pub(super) struct ThisHost {
    host: WindowsHost,
    questions: Questions,
    /// The names of the users that have processes, by their SID.
    users: Mutex<HashMap<String, String>>,
    /// The load averages, and when they were last brought up to date.
    load: Mutex<Option<(Instant, LoadMetrics)>>,
}

impl ThisHost {
    /// Reads the counters of the processors, so that the first report has earlier ones to compare with, and begins to
    /// follow the load.
    pub(super) fn prepare(&'static self) {
        self.host.cpu(&self.ask(PROCESSOR_QUESTIONS));
        // It never ends, so it is not begun twice.
        let follow = || self.follow_load();
        self.questions.ask(
            Duration::ZERO,
            [("the queue of the processors".to_string(), follow)],
        );
    }

    pub(super) fn report(
        &'static self,
        secret_key: &str,
        agent_version: &str,
        watched: Option<&WatchedProcesses>,
    ) -> ServerMonitorReport {
        let now = Instant::now();
        let mut answers = self.ask(PROCESSOR_QUESTIONS.into_iter().chain(QUESTIONS));
        answers.volumes = self.volumes(answers.folders());
        answers.users = self.users(&answers.processes);
        answers.uptime = Duration::from_millis(winsafe::GetTickCount64());
        answers.processor_count = winsafe::GetNativeSystemInfo().dwNumberOfProcessors as usize;
        // The averages of a queue that cannot be read any more say nothing of now.
        answers.load = self
            .load
            .lock()
            .as_ref()
            .filter(|(read_at, _)| read_at.elapsed() < 4 * LOAD_INTERVAL)
            .map(|(_, load)| load.clone());
        let sender = Sender {
            secret_key,
            agent_version,
            clock: Utc::now(),
        };
        self.host.report(sender, &answers, watched, now)
    }

    fn ask(&self, questions: impl IntoIterator<Item = Question>) -> Answers {
        let questions: Vec<Question> = questions.into_iter().collect();
        let asked = questions.iter().map(|(what, ask)| (what.to_string(), *ask));
        let mut brought = self.questions.ask(ANSWER_LIMIT, asked);
        let mut answers = Answers::default();
        for (what, _) in questions {
            let problem = match brought.remove(what) {
                Some(Ok(fill)) => {
                    fill(&mut answers);
                    None
                }
                Some(Err(reason)) => Some(reason),
                None => Some("no answer in time".to_string()),
            };
            self.host.problems.note(what, problem);
        }
        answers
    }

    /// Every volume at a letter or in a folder, those of network drives too.
    fn volumes(&self, folders: Vec<String>) -> Option<Vec<Volume>> {
        let letters = winsafe::GetLogicalDriveStrings();
        let problem = letters.as_ref().err().map(ToString::to_string);
        self.host
            .problems
            .note("the letters of the drives", problem);
        let letters = letters.ok()?.into_iter().filter_map(|root| {
            let kind = winsafe::GetDriveType(Some(&root));
            let is_drive = kind != co::DRIVE::UNKNOWN && kind != co::DRIVE::NO_ROOT_DIR;
            is_drive.then(|| root.trim_end_matches('\\').to_string())
        });
        let paths = letters.chain(folders);
        let (volumes, problem) = self.questions.ask_paths(REMOTE_LIMIT, paths, volume_at);
        self.host.problems.note("the usage of a disk", problem);
        Some(
            volumes
                .into_iter()
                .filter_map(|(_, volume)| volume)
                .collect(),
        )
    }

    fn users(&self, processes: &[Process]) -> HashMap<String, String> {
        let present: HashSet<&str> = processes
            .iter()
            .map(|process| process.user.as_str())
            .filter(|sid| !sid.is_empty())
            .collect();
        let mut users = self.users.lock();
        users.retain(|sid, _| present.contains(sid.as_str()));
        let unknown = present
            .into_iter()
            .filter(|sid| !users.contains_key(*sid))
            .map(str::to_string);
        let (names, problem) = self.questions.ask_paths(REMOTE_LIMIT, unknown, user_name);
        self.host.problems.note("the name of a user", problem);
        users.extend(names);
        users.clone()
    }

    /// Windows has no load average. In its place, the agent takes how many threads wait for a processor.
    fn follow_load(&self) {
        let mut connection = None;
        loop {
            let read_at = Instant::now();
            let waiting = processor_queue(&mut connection);
            let problem = waiting.as_ref().err().cloned();
            self.host
                .problems
                .note("the queue of the processors", problem);
            if let Ok(waiting) = waiting {
                let mut load = self.load.lock();
                let averages = load
                    .take()
                    .map(|(_, averages)| averages)
                    .unwrap_or_default();
                let averages = next_load(&averages, waiting, LOAD_INTERVAL.as_secs_f64());
                *load = Some((read_at, averages));
            }
            std::thread::sleep(LOAD_INTERVAL.saturating_sub(read_at.elapsed()));
        }
    }
}

/// `Win32_PerfRawData_PerfOS_System`.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ProcessorQueue {
    processor_queue_length: u64,
}

/// How many threads wait for a processor. A connection that failed is not used again.
fn processor_queue(connection: &mut Option<WMIConnection>) -> Result<f64, String> {
    let open = match connection.take() {
        Some(open) => open,
        None => WMIConnection::with_namespace_path(CIMV2).map_err(text)?,
    };
    let rows: Vec<ProcessorQueue> = open
        .raw_query("SELECT ProcessorQueueLength FROM Win32_PerfRawData_PerfOS_System")
        .map_err(text)?;
    *connection = Some(open);
    let queue = rows.first().ok_or("Windows has no counter of it")?;
    Ok(queue.processor_queue_length as f64)
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Asks for rows of a class and puts them into their place.
fn rows<T: DeserializeOwned + Send + 'static>(
    namespace: &str,
    query: &str,
    put: fn(&mut Answers, Vec<T>),
) -> Result<Fill, String> {
    let rows = WMIConnection::with_namespace_path(namespace)
        .and_then(|connection| connection.raw_query(query))
        .map_err(text)?;
    Ok(Box::new(move |answers| put(answers, rows)))
}

fn edition() -> Result<Edition, String> {
    let text = |name| registry_text(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", name);
    let number = |name| registry_number(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", name);
    let build = text("CurrentBuildNumber")?;
    let options = r"SYSTEM\CurrentControlSet\Control\ProductOptions";
    Ok(Edition {
        product_name: text("ProductName")?,
        // Before 20H2 it had another name.
        release: text("DisplayVersion").or_else(|_| text("ReleaseId"))?,
        version: [
            number("CurrentMajorVersionNumber")?,
            number("CurrentMinorVersionNumber")?,
            build.parse().map_err(|_| format!("{build} is no build"))?,
            number("UBR")?,
        ],
        product_type: registry_text(options, "ProductType")?,
    })
}

fn registry_value(key: &str, name: &str, kind: co::RRF) -> Result<RegistryValue, String> {
    HKEY::LOCAL_MACHINE
        .RegGetValue(Some(key), Some(name), kind)
        .map_err(|err| format!("{name} in the registry: {err}"))
}

fn registry_text(key: &str, name: &str) -> Result<String, String> {
    match registry_value(key, name, co::RRF::RT_REG_SZ)? {
        RegistryValue::Sz(text) => Ok(text),
        _ => Err(format!("{name} in the registry is no text")),
    }
}

fn registry_number(key: &str, name: &str) -> Result<u32, String> {
    match registry_value(key, name, co::RRF::RT_REG_DWORD)? {
        RegistryValue::Dword(number) => Ok(number),
        _ => Err(format!("{name} in the registry is no number")),
    }
}

/// The running processes. One the agent may not ask has no more than a name, a pid and threads.
fn processes() -> SysResult<Vec<Process>> {
    let mut list = HPROCESSLIST::CreateToolhelp32Snapshot(co::TH32CS::SNAPPROCESS, None)?;
    let mut processes = Vec::new();
    for entry in list.iter_processes() {
        let entry = entry?;
        let mut process = Process {
            pid: entry.th32ProcessID,
            name: entry.szExeFile(),
            threads: entry.cntThreads,
            ..Process::default()
        };
        let access = co::PROCESS::QUERY_LIMITED_INFORMATION;
        if let Ok(handle) = HPROCESS::OpenProcess(access, false, process.pid) {
            // They fail for one that has ended since.
            let _ = read_usage(&handle, &mut process);
            process.user = user_sid(&handle).unwrap_or_default();
        }
        processes.push(process);
    }
    Ok(processes)
}

fn read_usage(handle: &HPROCESS, process: &mut Process) -> SysResult<()> {
    let (started, _, kernel, user) = handle.GetProcessTimes()?;
    process.started_ms = unix_ms(started.into());
    process.cpu_seconds = (u64::from(kernel) + u64::from(user)) as f64 / 1e7;
    process.memory_bytes = handle.GetProcessMemoryInfo()?.WorkingSetSize as u64;
    Ok(())
}

fn user_sid(handle: &HPROCESS) -> SysResult<String> {
    let token = handle.OpenProcessToken(co::TOKEN::QUERY)?;
    let TokenInfo::User(user) = token.GetTokenInformation(co::TOKEN_INFORMATION_CLASS::User)?
    else {
        return Ok(String::new());
    };
    user.User
        .Sid()
        .map_or(Ok(String::new()), |sid| winsafe::ConvertSidToStringSid(sid))
}

fn user_name(sid: &str) -> Result<String, String> {
    let sid = winsafe::ConvertStringSidToSid(sid).map_err(text)?;
    let (name, domain, _) = winsafe::LookupAccountSid(None, &sid).map_err(text)?;
    Ok(format!("{domain}\\{name}"))
}

/// The volume at a letter or a folder; none for a drive without a disc or a card in it.
fn volume_at(path: &str) -> Result<Option<Volume>, String> {
    let root = format!("{}\\", path.trim_end_matches('\\'));
    let mut volume = Volume {
        path: path.to_string(),
        file_system: String::new(),
        total: 0,
        free: 0,
    };
    let file_system = Some(&mut volume.file_system);
    let read = winsafe::GetVolumeInformation(Some(&root), None, None, None, None, file_system)
        .and_then(|()| {
            let (total, free) = (Some(&mut volume.total), Some(&mut volume.free));
            winsafe::GetDiskFreeSpaceEx(Some(&root), None, total, free)
        });
    match read {
        Ok(()) => Ok(Some(volume)),
        Err(co::ERROR::NOT_READY | co::ERROR::NO_MEDIA_IN_DRIVE) => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}
