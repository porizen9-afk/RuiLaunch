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
    prefix: Vec<u16>,
    items: Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
}

#[derive(Default)]
pub(super) struct Sample {
    pub cpu: Option<f64>,
    pub mb: Option<usize>,
    pub gpu: Option<f64>,
    pub boosted: Option<bool>,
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
        let pid = crate::core::vm_pid(&info, instance).ok_or("no_vm_pid")?;
        let vm = Self::open(pid).ok_or("process_unavailable")?;
        unsafe {
            check_vm(vm.handle.as_raw_handle(), manager)?;
        }
        Ok(vm)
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
            prefix: format!("pid_{pid}_").encode_utf16().collect(),
            items: Vec::new(),
        })
    }

    pub(super) fn add_gpu(&mut self, query: isize) {
        let path = wide(r"\GPU Engine(*)\Utilization Percentage");
        let mut h = 0;
        if unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut h) } == 0 {
            self.gpu = h;
        }
    }

    // Some machines have several adapters or GPU engines. Report the highest
    // individual engine use for this PID only. Do not sum parallel engines.
    unsafe fn gpu_peak(&mut self) -> Option<f64> {
        if self.gpu == 0 {
            return None;
        }
        let (mut bytes, mut count) = (0, 0);
        if PdhGetFormattedCounterArrayW(
            self.gpu,
            PDH_FMT_DOUBLE,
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
            self.gpu,
            PDH_FMT_DOUBLE,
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
                n.is_finite().then(|| n.clamp(0., 100.))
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
                gpu: if gpu_ready { self.gpu_peak() } else { None },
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
