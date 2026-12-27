//! Sample a single verified headless process. Never infer game FPS from host counters.
use super::{check_vm, is_netease, named, parse, wide, Exe};
use std::{
    mem::{size_of, zeroed},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::FILETIME,
    System::{Performance::*, ProcessStatus::*, Threading::*},
};

pub(super) struct Vm {
    handle: OwnedHandle,
    previous: Option<(u64, u64)>,
    gpu: isize,
    shared: isize,
    pub(super) pid: u32,
    pub(super) nx: bool,
    pub(super) nem: bool,
    threads: std::collections::BTreeMap<u32, (u64, u64)>,
    clock: std::time::Instant,
    prefix: Vec<u16>,
    items: Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
}

#[derive(Default)]
pub(super) struct Sample {
    pub cpu: Option<f64>,
    pub mb: Option<usize>,
    pub gpu: Option<f64>,
    pub boosted: Option<bool>,
    pub shared: Option<f64>,
}

impl Vm {
    pub(super) fn detect(manager: &Path, instance: super::Instance) -> Result<Self, &'static str> {
        if !named(manager) || !is_netease(manager) {
            return Err("manager_unverified");
        }
        let data = Exe(manager.to_owned(), instance)
            .raw(&["info", "-v", instance.id()], 3)
            .map_err(|_| "info_failed")?;
        let info = parse(&data, instance).map_err(|_| "info_format")?;
        if let Some(pid) = crate::core::vm_pid(&info, instance) {
            if let Some(vm) = Self::open(pid) {
                if unsafe { check_vm(vm.handle.as_raw_handle(), manager) }.is_ok() {
                    return Ok(vm);
                }
            }
        }
        Self::nx_service(manager, instance, &info)
    }

    // MuMu 6 may host a VM in the signed NX service outside nx_main.
    // Log-derived handles are query-only and never forwarded to QoS/priority.
    fn nx_service(
        manager: &Path,
        instance: super::Instance,
        info: &serde_json::Value,
    ) -> Result<Self, &'static str> {
        use std::io::Read;
        if !matches!(
            info["is_process_started"].to_string().trim_matches('"'),
            "1" | "true"
        ) || info
            .get("index")
            .is_some_and(|id| id.to_string().trim_matches('"') != instance.id())
        {
            return Err("vm_inactive");
        }
        let root = super::install_root(manager).ok_or("vm_path")?;
        let dir = root
            .join("vms")
            .join(format!("MuMuPlayerGlobal-15.0-{}", instance.id()))
            .join("logs");
        let mut bytes = Vec::new();
        std::fs::File::open(dir.join("VBox.log"))
            .and_then(|f| f.take(262144).read_to_end(&mut bytes))
            .map_err(|_| "no_vm_pid")?;
        let log = String::from_utf8_lossy(&bytes);
        let pid = log
            .lines()
            .take(40)
            .find_map(|s| s.split_once("Process ID: ")?.1.trim().parse::<u32>().ok())
            .ok_or("no_vm_pid")?;
        let mut vm = Self::open(pid).ok_or("nx_unavailable")?;
        let expected = std::env::var_os("ProgramFiles")
            .map(std::path::PathBuf::from)
            .ok_or("nx_path")?
            .join(r"MuMuNxVbox\Hypervisor\MuMuNxSVC.exe");
        let mut image = [0u16; 2048];
        let mut n = image.len() as u32;
        if unsafe {
            QueryFullProcessImageNameW(vm.handle.as_raw_handle(), 0, image.as_mut_ptr(), &mut n)
        } == 0
            || !super::data_string(&image).eq_ignore_ascii_case(&expected.to_string_lossy())
            || !super::is_netease(&expected)
        {
            return Err("nx_unverified");
        }
        let mut first = Vec::new();
        std::fs::File::open(dir.join("shell.log"))
            .and_then(|f| f.take(512).read_to_end(&mut first))
            .map_err(|_| "nx_identity")?;
        if !String::from_utf8_lossy(&first)
            .lines()
            .next()
            .unwrap_or("")
            .contains(&format!(" {pid}/"))
        {
            return Err("nx_identity");
        }
        vm.nx = true;
        vm.nem = log.contains("NEMR3Init: Snail execution mode is active");
        Ok(vm)
    }

    pub(super) fn busiest(&mut self) -> Option<(u32, f64)> {
        use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
        unsafe {
            let raw = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if raw == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
                return None;
            }
            let snap = OwnedHandle::from_raw_handle(raw);
            let mut item: THREADENTRY32 = zeroed();
            item.dwSize = size_of::<THREADENTRY32>() as u32;
            let mut ok = Thread32First(snap.as_raw_handle(), &mut item);
            let mut found = std::collections::BTreeMap::new();
            while ok != 0 && found.len() < 256 {
                if item.th32OwnerProcessID == self.pid {
                    let tid = item.th32ThreadID;
                    let raw = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, tid);
                    if !raw.is_null() {
                        let thread = OwnedHandle::from_raw_handle(raw);
                        let t = thread.as_raw_handle();
                        let (mut birth, mut end, mut k, mut u) =
                            (zeroed(), zeroed(), zeroed(), zeroed());
                        if GetProcessIdOfThread(t) == self.pid
                            && GetThreadTimes(t, &mut birth, &mut end, &mut k, &mut u) != 0
                        {
                            let val = |v: FILETIME| {
                                ((v.dwHighDateTime as u64) << 32) | v.dwLowDateTime as u64
                            };
                            found.insert(tid, (val(birth), val(k) + val(u)));
                        }
                    }
                }
                ok = Thread32Next(snap.as_raw_handle(), &mut item);
            }
            let elapsed = self.clock.elapsed().as_secs_f64();
            self.clock = std::time::Instant::now();
            let top = found
                .iter()
                .filter_map(|(&tid, &(birth, now))| {
                    let &(old, prev) = self.threads.get(&tid)?;
                    (old == birth && elapsed > 0.).then(|| {
                        (
                            tid,
                            (now.saturating_sub(prev) as f64 / 1e5 / elapsed).min(100.),
                        )
                    })
                })
                .max_by(|a, b| a.1.total_cmp(&b.1));
            self.threads = found;
            top
        }
    }

    fn open(pid: u32) -> Option<Self> {
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if raw.is_null() {
            return None;
        }
        Some(Self {
            handle: unsafe { OwnedHandle::from_raw_handle(raw) },
            previous: None,
            gpu: 0,
            shared: 0,
            pid,
            nx: false,
            nem: false,
            clock: std::time::Instant::now(),
            threads: Default::default(),
            prefix: format!("pid_{pid}_").encode_utf16().collect(),
            items: Vec::new(),
        })
    }

    pub(super) fn add_gpu(&mut self, query: isize) {
        let memory = wide(r"\GPU Process Memory(*)\Shared Usage");
        unsafe {
            PdhAddEnglishCounterW(query, memory.as_ptr(), 0, &mut self.shared);
        }
        let path = wide(r"\GPU Engine(*)\Utilization Percentage");
        let mut h = 0;
        if unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut h) } == 0 {
            self.gpu = h;
        }
    }

    // Some machines have several adapters or GPU engines. Report the highest
    // individual engine use for this PID only. Do not sum parallel engines.
    unsafe fn gpu_peak(&mut self, counter: isize) -> Option<f64> {
        if counter == 0 {
            return None;
        }
        let (mut bytes, mut count) = (0, 0);
        if PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE | 0x8000,
            &mut bytes,
            &mut count,
            null_mut(),
        ) != PDH_MORE_DATA
            || bytes == 0
            || bytes > 8 * 1024 * 1024
        {
            return None;
        }
        self.items.resize_with(
            (bytes as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>()),
            || zeroed(),
        );
        if PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE | 0x8000,
            &mut bytes,
            &mut count,
            self.items.as_mut_ptr(),
        ) != 0
        {
            return None;
        }
        self.items
            .get(..count as usize)?
            .iter()
            .filter_map(|item| {
                if item.FmtValue.CStatus > 1 || item.szName.is_null() {
                    return None;
                }
                // The first mismatch (including the NUL) ends comparison.
                if !self
                    .prefix
                    .iter()
                    .enumerate()
                    .all(|(i, c)| *item.szName.add(i) == *c)
                {
                    return None;
                }
                let n = item.FmtValue.Anonymous.doubleValue;
                (n.is_finite() && n >= 0.).then_some(n)
            })
            .reduce(f64::max)
    }

    pub(super) fn sample(&mut self, system_time: Option<u64>, gpu_ready: bool) -> Sample {
        let h = self.handle.as_raw_handle();
        unsafe {
            let mut code = 0;
            if GetExitCodeProcess(h, &mut code) == 0 || code != super::STILL_ACTIVE as u32 {
                self.previous = None;
                return Sample::default();
            }
            let (mut start, mut end, mut kernel, mut user) =
                (zeroed(), zeroed(), zeroed(), zeroed());
            let val = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
            let now = system_time.and_then(|total| {
                (GetProcessTimes(h, &mut start, &mut end, &mut kernel, &mut user) != 0)
                    .then(|| (total, val(kernel) + val(user)))
            });
            let cpu = self
                .previous
                .zip(now)
                .and_then(|((old, used), (new, current))| {
                    if new <= old || current < used {
                        return None;
                    }
                    Some((100. * (current - used) as f64 / (new - old) as f64).min(100.))
                });
            self.previous = now;
            let mut pm: PROCESS_MEMORY_COUNTERS = zeroed();
            let mb =
                (GetProcessMemoryInfo(h, &mut pm, size_of::<PROCESS_MEMORY_COUNTERS>() as u32)
                    != 0)
                    .then_some(pm.WorkingSetSize / 1048576);
            let priority = GetPriorityClass(h);
            Sample {
                cpu,
                mb,
                gpu: if gpu_ready {
                    self.gpu_peak(self.gpu).map(|v| v.min(100.))
                } else {
                    None
                },
                shared: if gpu_ready {
                    self.gpu_peak(self.shared).map(|n| n / 1048576.)
                } else {
                    None
                },
                boosted: (priority != 0).then_some(priority == ABOVE_NORMAL_PRIORITY_CLASS),
            }
        }
    }
}

#[cfg(test)]
#[test]
fn own_process_yields_valid_cpu_and_working_set_without_gpu() {
    let mut vm = Vm::open(std::process::id()).unwrap();
    let first = vm.sample(Some(1), false);
    assert!(first.mb.is_some_and(|n| n > 0));
    assert!(first.cpu.is_none());
    let second = vm.sample(Some(10_000_001), true);
    assert!(second.cpu.is_some_and(|n| (0.0..=100.0).contains(&n)));
    assert!(second.gpu.is_none());
    assert!(second.boosted.is_some());
}

// Separate from GPU enumeration: the automatic sample requests just two scalar
// counters and available memory. No ADB commands or roster of other processes.
#[derive(Default)]
pub(super) struct Counters {
    mhz: isize,
    reads: isize,
    disk: isize,
    pagefile: isize,
    perf: isize,
    pages: isize,
}
impl Counters {
    pub(super) unsafe fn attach(query: isize) -> Self {
        let add = |path: &str| {
            let mut h = 0;
            if PdhAddEnglishCounterW(query, wide(path).as_ptr(), 0, &mut h) == 0 {
                h
            } else {
                0
            }
        };
        Self {
            mhz: add(r"\Processor Information(_Total)\Processor Frequency"),
            reads: add(r"\Memory\Page Reads/sec"),
            disk: add(r"\PhysicalDisk(_Total)\Avg. Disk sec/Transfer"),
            pagefile: add(r"\Paging File(_Total)\% Usage"),
            perf: add(r"\Processor Information(_Total)\% Processor Performance"),
            pages: add(r"\Memory\Pages Input/sec"),
        }
    }
    pub(super) unsafe fn extended(&self, ready: bool) -> String {
        let v = |h, scale: f64| {
            let mut data: PDH_FMT_COUNTERVALUE = zeroed();
            if !ready
                || h == 0
                || PdhGetFormattedCounterValue(h, PDH_FMT_DOUBLE | 0x8000, null_mut(), &mut data)
                    != 0
                || data.CStatus > 1
            {
                return String::new();
            }
            let x = data.Anonymous.doubleValue * scale;
            if x.is_finite() && x >= 0. {
                format!("{x:.3}")
            } else {
                String::new()
            }
        };
        format!(
            "{},{},{},{}",
            v(self.disk, 1000.),
            v(self.pagefile, 1.),
            v(self.perf, 1.),
            v(self.pages, 1.)
        )
    }
    pub(super) unsafe fn read(&self, ready: bool) -> crate::stability::Host {
        use windows_sys::Win32::System::SystemInformation::*;
        // pdh.h defines this flag but windows-sys 0.59 omits it.
        const PDH_FMT_NOCAP100: u32 = 0x8000;
        let value = |h| {
            let mut v: PDH_FMT_COUNTERVALUE = zeroed();
            if !ready
                || h == 0
                || PdhGetFormattedCounterValue(
                    h,
                    PDH_FMT_DOUBLE | PDH_FMT_NOCAP100,
                    null_mut(),
                    &mut v,
                ) != 0
                || v.CStatus > 1
            {
                return None;
            }
            let x = v.Anonymous.doubleValue;
            (x.is_finite() && x >= 0.).then(|| x.round() as u32)
        };
        let mut r: MEMORYSTATUSEX = zeroed();
        r.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        crate::stability::Host {
            free: (GlobalMemoryStatusEx(&mut r) != 0).then_some(r.ullAvailPhys / 1048576),
            mhz: value(self.mhz).filter(|n| *n > 0),
            reads: value(self.reads),
        }
    }
}
pub(super) fn automatic(instance: super::Instance) -> std::sync::mpsc::Sender<()> {
    use std::{sync::mpsc, time::Duration};
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let wait = |sec| {
            matches!(
                rx.recv_timeout(Duration::from_secs(sec)),
                Err(mpsc::RecvTimeoutError::Timeout)
            )
        };
        if !wait(15) {
            return;
        }
        let samples = collect(60, || wait(1));
        if samples.len() != 60 {
            return;
        }
        if let Ok(dir) = super::root() {
            let id = instance.id();
            let header=format!("RuiLaunch · Фокус · MuMu № {id} · 60 с\r\nТолько показатели Windows. Для времени кадров откройте «Замер и FPS».\r\n");
            let mut report = header + &crate::stability::report(&samples);
            report.push_str("\r\nsecond,available_mb,cpu_mhz,page_reads_per_sec\r\n");
            for (i, s) in samples.iter().enumerate() {
                report.push_str(&format!(
                    "{},{},{}\r\n",
                    i + 1,
                    s.free.map(|n| n.to_string()).unwrap_or_default(),
                    s.fields()
                ));
            }
            let _ = std::fs::write(dir.join(format!("focus-{id}.txt")), report);
        }
    });
    tx
}

fn collect(count: usize, wait: impl Fn() -> bool) -> Vec<crate::stability::Host> {
    let mut samples = Vec::with_capacity(count);
    let mut q = 0;
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        let counters = if PdhOpenQueryW(std::ptr::null(), 0, &mut q) == 0 {
            let c = Counters::attach(q);
            PdhCollectQueryData(q);
            c
        } else {
            Counters::default()
        };
        for _ in 0..count {
            if !wait() {
                break;
            }
            samples.push(counters.read(q != 0 && PdhCollectQueryData(q) == 0));
        }
        if q != 0 {
            PdhCloseQuery(q);
        }
    }

    samples
}
#[test]
fn live_windows_sampling_and_cancellation() {
    std::thread::spawn(|| {
        let samples = collect(2, || {
            std::thread::sleep(std::time::Duration::from_secs(1));
            true
        });
        assert_eq!(samples.len(), 2);
        assert!(samples.iter().all(|s| s.free.is_some_and(|v| v > 0)));
        assert!(samples.iter().all(|s| s.mhz.is_none_or(|v| v > 100)));
        assert!(collect(60, || false).is_empty());
    })
    .join()
    .unwrap();
}
