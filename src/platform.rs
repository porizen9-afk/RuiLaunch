mod metrics;
mod qos;
use crate::core::{parse, plan, Instance, Manager, Mode, Profile, Res};
use serde_json::Value;
use std::{
    env, fs,
    io::Read,
    mem::{size_of, zeroed},
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Cryptography::*, WinTrust::*},
    System::{Power::*, Registry::*, SystemInformation::*},
    UI::Controls::Dialogs::*,
};
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn data_string(s: &[u16]) -> String {
    String::from_utf16_lossy(s.split(|c| *c == 0).next().unwrap_or(&[]))
}
pub fn root() -> Res<PathBuf> {
    let d = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("Недоступен LocalAppData.")?;
    Ok(d.join("RuiLaunch"))
}
pub struct System {
    pub hz: u32,
    pub ram: u64,
    pub cores: u32,
    pub battery: bool,
    pub profile: Profile,
}
pub fn system(mode: Mode) -> System {
    unsafe {
        let mut ram: MEMORYSTATUSEX = zeroed();
        ram.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        GlobalMemoryStatusEx(&mut ram);
        let mut p: SYSTEM_POWER_STATUS = zeroed();
        let battery = GetSystemPowerStatus(&mut p) == 0 || p.ACLineStatus != 1;
        let mut n = 0;
        GetLogicalProcessorInformation(null_mut(), &mut n);
        let mut buf: Vec<SYSTEM_LOGICAL_PROCESSOR_INFORMATION> =
            vec![zeroed(); n as usize / size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>()];
        let cores = if n != 0 && GetLogicalProcessorInformation(buf.as_mut_ptr(), &mut n) != 0 {
            buf.iter()
                .filter(|c| c.Relationship == RelationProcessorCore)
                .count() as u32
        } else {
            0
        };
        let ram = ram.ullTotalPhys / 1048576;
        use windows_sys::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, ReleaseDC, VREFRESH};
        let dc = GetDC(null_mut());
        let hz = GetDeviceCaps(dc, VREFRESH as i32).max(0) as u32;
        ReleaseDC(null_mut(), dc);
        System {
            ram,
            cores,
            battery,
            hz,
            profile: plan(cores, ram, battery, hz, mode),
        }
    }
}
fn get(h: HKEY, key: &str, name: &str) -> Option<String> {
    let mut data = [0u16; 2048];
    let mut bytes = 4096;
    let code = unsafe {
        RegGetValueW(
            h,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if code == 0 {
        Some(data_string(&data))
    } else {
        None
    }
}
fn install_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for h in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for key in [
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        ] {
            unsafe {
                let mut k = null_mut();
                if RegOpenKeyExW(h, wide(key).as_ptr(), 0, KEY_READ, &mut k) != 0 {
                    continue;
                }
                for i in 0..4096 {
                    let mut b = [0u16; 512];
                    let mut len = 512;
                    if RegEnumKeyExW(
                        k,
                        i,
                        b.as_mut_ptr(),
                        &mut len,
                        null(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    ) != 0
                    {
                        break;
                    }
                    let id = data_string(&b);
                    let name = get(k, &id, "DisplayName").unwrap_or_default();
                    if !name.to_lowercase().contains("mumu") {
                        continue;
                    }
                    if let Some(path) = get(k, &id, "InstallLocation") {
                        paths.push(PathBuf::from(path.trim_matches('"')));
                    }
                    if let Some(icon) = get(k, &id, "DisplayIcon") {
                        let file =
                            PathBuf::from(icon.split(',').next().unwrap_or("").trim_matches('"'));
                        if let Some(parent) = file.parent() {
                            paths.push(parent.to_path_buf())
                        }
                    }
                }
                RegCloseKey(k);
            }
        }
    }
    for key in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(d) = env::var_os(key) {
            for base in ["Netease", "NetEase Games", "", "Programs\\Netease"] {
                for sub in [
                    "MuMuPlayerGlobal-12.0",
                    "MuMuPlayer-12.0",
                    "MuMuPlayerGlobal",
                    "MuMuPlayer",
                ] {
                    paths.push(PathBuf::from(&d).join(base).join(sub));
                }
            }
        }
    }
    paths
}
fn named(file: &Path) -> bool {
    file.is_absolute()
        && file
            .file_name()
            .and_then(|x| x.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("MuMuManager.exe"))
        && !file.to_string_lossy().starts_with(r"\\")
        && file.is_file()
}
pub fn find() -> Option<PathBuf> {
    if let Some(f) = root()
        .ok()
        .and_then(|p| fs::read_to_string(p.join("manager.txt")).ok())
        .map(PathBuf::from)
        .filter(|f| named(f))
    {
        return Some(f);
    }
    for base in install_paths() {
        for sub in ["", "nx_main", "shell", "shell\\bin", "shell\\sdk"] {
            let target = base.join(sub).join("MuMuManager.exe");
            if named(&target) {
                return Some(target);
            }
        }
    }
    None
}
pub fn select(hwnd: HWND) -> Option<PathBuf> {
    unsafe {
        let mut buf = [0u16; 4096];
        let mut dlg: OPENFILENAMEW = zeroed();
        let filter = wide("Диспетчер MuMu (MuMuManager.exe)\0MuMuManager.exe\0");
        let title = wide("Выберите MuMuManager.exe в папке установленного MuMuPlayer");
        dlg.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        dlg.hwndOwner = hwnd;
        dlg.lpstrFile = buf.as_mut_ptr();
        dlg.nMaxFile = buf.len() as u32;
        dlg.lpstrTitle = title.as_ptr();
        dlg.lpstrFilter = filter.as_ptr();
        dlg.Flags = OFN_EXPLORER
            | OFN_NOCHANGEDIR
            | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_DONTADDTORECENT;
        if GetOpenFileNameW(&mut dlg) == 0 {
            return None;
        }
        Some(PathBuf::from(data_string(&buf)))
    }
}
// Use the signer of the validated Authenticode chain. Never search PATH,
// run the download stub, request administrator rights or hand input to cmd.
fn signer(path: &Path) -> Option<String> {
    unsafe {
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut file: WINTRUST_FILE_INFO = zeroed();
        file.cbStruct = size_of::<WINTRUST_FILE_INFO>() as u32;
        file.pcwszFilePath = name.as_ptr();
        let mut trust: WINTRUST_DATA = zeroed();
        trust.cbStruct = size_of::<WINTRUST_DATA>() as u32;
        trust.dwUIChoice = WTD_UI_NONE;
        trust.dwUnionChoice = WTD_CHOICE_FILE;
        trust.Anonymous.pFile = &mut file;
        trust.dwStateAction = WTD_STATEACTION_VERIFY;
        trust.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;
        let mut guid = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let ok = WinVerifyTrust(
            INVALID_HANDLE_VALUE,
            &mut guid,
            (&mut trust as *mut WINTRUST_DATA).cast(),
        ) == 0;
        let mut result = None;
        if ok && !trust.hWVTStateData.is_null() {
            let provider = WTHelperProvDataFromStateData(trust.hWVTStateData);
            if !provider.is_null() {
                let chain = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
                if !chain.is_null() {
                    let cert = WTHelperGetProvCertFromChain(chain, 0);
                    if !cert.is_null() && !(*cert).pCert.is_null() {
                        let mut name = [0u16; 512];
                        if CertGetNameStringW(
                            (*cert).pCert,
                            CERT_NAME_SIMPLE_DISPLAY_TYPE,
                            0,
                            null(),
                            name.as_mut_ptr(),
                            512,
                        ) > 1
                        {
                            result = Some(data_string(&name));
                        }
                    }
                }
            }
        }
        trust.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(
            INVALID_HANDLE_VALUE,
            &mut guid,
            (&mut trust as *mut WINTRUST_DATA).cast(),
        );
        result
    }
}
pub struct Exe(PathBuf, Instance);
impl Exe {
    pub fn open(path: PathBuf, instance: Instance) -> Res<Self> {
        if !named(&path) {
            return Err("Нужен MuMuManager.exe из папки установленного MuMuPlayer.".into());
        }
        if !is_netease(&path) {
            return Err("Не подтверждена подпись NetEase у MuMuManager.exe. Проверьте путь и обновите MuMu из официального источника.".into());
        }
        let dir = root()?;
        if fs::create_dir_all(&dir).is_ok() {
            let _ = fs::write(dir.join("manager.txt"), path.to_string_lossy().as_bytes());
        }
        Ok(Self(path, instance))
    }
}
impl Exe {
    fn raw(&self, args: &[&str], timeout: u64) -> Res<Vec<u8>> {
        use windows_sys::Win32::System::Threading::{
            BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW,
        };
        // Lower only short-lived status queries, never a command starting MuMu.
        let flags = if args.first() == Some(&"info") || args.contains(&"info") {
            CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
        } else {
            CREATE_NO_WINDOW
        };
        let mut proc = Command::new(&self.0)
            .args(args)
            .current_dir(self.0.parent().unwrap())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(flags)
            .spawn()
            .map_err(|_| "Windows не смогла запустить MuMuManager.exe.")?;
        let out = proc.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let mut raw = Vec::new();
            if out.take(1_048_576).read_to_end(&mut raw).is_ok() {
                let _ = tx.send(raw);
            }
        });
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        match unsafe {
            WaitForSingleObject(
                proc.as_raw_handle(),
                timeout.saturating_mul(1000).min(u32::MAX as u64 - 1) as u32,
            )
        } {
            WAIT_OBJECT_0 => {}
            WAIT_TIMEOUT => {
                let _ = proc.kill();
                let _ = proc.wait();
                return Err("MuMuManager не отвечает. Повторите после запуска MuMu.".into());
            }
            _ => return Err("Не удалось дождаться ответа MuMu.".into()),
        }
        if !proc
            .wait()
            .map_err(|_| "Ошибка чтения состояния MuMu.")?
            .success()
        {
            return Err("MuMuManager отклонил команду. Проверьте выбранный экземпляр.".into());
        }
        // Some launch commands leave a pipe inherited by the VM. The app
        // and VM status checks still run even if an acknowledgement is absent.
        let launch = args.first() == Some(&"control") && args.contains(&"launch");
        match rx.recv_timeout(Duration::from_millis(if launch { 350 } else { 3000 })) {
            Ok(bytes) => Ok(bytes),
            Err(_) if launch => Ok(Vec::new()),
            Err(_) => Err("Нет ответа от MuMuManager.".into()),
        }
    }
}

impl Manager for Exe {
    fn game(&self) -> String {
        root()
            .ok()
            .map(|dir| crate::core::binding(&dir, self.1))
            .unwrap_or_else(|| crate::core::BLACK.into())
    }
    fn foreground(&self) -> Option<String> {
        let raw = self
            .raw(
                &[
                    "adb",
                    "-v",
                    self.1.id(),
                    "-c",
                    "shell dumpsys activity activities",
                ],
                3,
            )
            .ok()?;
        crate::core::activity_package(&crate::frames::text(&raw, self.1.id())).map(str::to_owned)
    }

    fn installed(&self, pkg: &str) -> bool {
        if !crate::core::valid_package(pkg) {
            return false;
        }
        let cmd = format!("shell pm path {pkg}");
        self.raw(&["adb", "-v", self.1.id(), "-c", &cmd], 3)
            .ok()
            .is_some_and(|b| {
                crate::frames::text(&b, self.1.id())
                    .lines()
                    .map(str::trim)
                    .any(|s| s.starts_with("package:/") && s.ends_with(".apk"))
            })
    }
    fn instance(&self) -> Instance {
        self.1
    }
    fn optimize_new_vm(&self, pid: u32) -> bool {
        unthrottle_vm(pid, &self.0)
    }
    fn call(&self, args: &[&str]) -> Res<Value> {
        let raw = self.raw(args, 24)?;
        let result = parse(&raw, self.1);
        if args.first() == Some(&"control")
            && !args.contains(&"info")
            && result.is_err()
            && !raw.iter().any(|b| *b == b'{')
        {
            // Some builds acknowledge launches in text. run() checks the VM and app state separately.
            return Ok(Value::Null);
        }
        return result;
    }
}
/// Request only timestamps for the confirmed game surface. No connect,
/// permission, debug property, reset or write commands are issued.
fn sample_game(manager: Option<PathBuf>, instance: Instance) -> crate::frames::Frames {
    let mut frames = crate::frames::Frames::default();
    frames.reason = "MuMu не найден";
    let Some(path) = manager else { return frames };
    if !named(&path) || !is_netease(&path) {
        frames.reason = "MuMu не проверен";
        return frames;
    }
    let exe = Exe(path, instance);
    // Allow time to return to the game. Identify it by its exact surface,
    // since manager versions report different application state strings.
    thread::sleep(Duration::from_secs(3));
    let adb = |command: &str| {
        exe.raw(&["adb", "-v", instance.id(), "-c", command], 3)
            .ok()
            .map(|b| crate::frames::text(&b, instance.id()))
    };
    let apps = exe
        .raw(&["control", "-v", instance.id(), "app", "info", "-i"], 3)
        .ok()
        .and_then(|v| parse(&v, instance).ok());
    let bound = exe.game();
    let package = if bound == crate::core::BLACK {
        apps.as_ref()
            .and_then(crate::core::active_game)
            .unwrap_or(&bound)
    } else {
        &bound
    };
    let mut foreground = apps.as_ref().and_then(crate::core::active_id) == Some(package);
    let mut surface = None;
    for attempt in 0..2 {
        if attempt > 0 {
            thread::sleep(Duration::from_secs(2));
        }
        let split = || {
            exe.raw(
                &[
                    "adb",
                    "-v",
                    instance.id(),
                    "-c",
                    "shell",
                    "dumpsys",
                    "SurfaceFlinger",
                    "--list",
                ],
                3,
            )
            .ok()
            .map(|b| crate::frames::text(&b, instance.id()))
        };
        let Some(list) = (if attempt == 0 {
            adb("shell dumpsys SurfaceFlinger --list")
        } else {
            split()
        })
        .filter(|s| !s.trim().is_empty()) else {
            frames.reason = "Нет ответа ADB";
            continue;
        };
        let lower = list.to_ascii_lowercase();
        frames.reason = if [
            "permission denied",
            "permission denial",
            "unauthorized",
            "device offline",
            "adb disabled",
            "not allowed",
        ]
        .iter()
        .any(|e| lower.contains(e))
        {
            "Android не дал доступ"
        } else if list.contains(package) {
            "Нет игровой поверхности"
        } else {
            "Слой игры не найден"
        };
        if let Some(name) = crate::frames::layer(&list, package) {
            surface = Some((name.to_owned(), attempt));
            break;
        }
    }
    let Some((name, attempt)) = surface else {
        if !foreground {
            foreground = exe.foreground().as_deref() == Some(package);
        }
        if foreground {
            frames.reason = "Открыта · FPS недоступен";
        }
        return frames;
    };
    frames.reason = "Мало данных о кадрах";
    let command = format!("shell dumpsys SurfaceFlinger --latency '{name}'");
    let start = Instant::now();
    for offset in [0_u32, 5, 10, 15, 20, 25] {
        thread::sleep(Duration::from_secs(offset.into()).saturating_sub(start.elapsed()));
        let data = if attempt == 0 {
            adb(&command)
        } else {
            // Keep the command style that succeeded for --list.
            exe.raw(
                &[
                    "adb",
                    "-v",
                    instance.id(),
                    "-c",
                    "shell",
                    "dumpsys",
                    "SurfaceFlinger",
                    "--latency",
                    &format!("'{name}'"),
                ],
                3,
            )
            .ok()
            .map(|b| crate::frames::text(&b, instance.id()))
        };
        let Some(data) = data else {
            frames.reason = "ADB не ответил";
            break;
        };
        frames.record(offset, &data);
    }
    frames
}

pub fn probe(
    selected: Option<PathBuf>,
    instance: Instance,
    focus: bool,
    target: u32,
    progress: impl Fn(&str),
) -> Res<String> {
    use windows_sys::Win32::System::{
        Performance::*,
        ProcessStatus::*,
        Threading::{GetCurrentProcess, GetSystemTimes},
    };
    fn times() -> Option<(u64, u64)> {
        unsafe {
            let (mut i, mut k, mut u) = (zeroed(), zeroed(), zeroed());
            let val =
                |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) + u64::from(t.dwLowDateTime);
            (GetSystemTimes(&mut i, &mut k, &mut u) != 0).then(|| (val(i), val(k) + val(u)))
        }
    }
    let detected = selected
        .as_deref()
        .ok_or("no_manager")
        .and_then(|p| metrics::Vm::detect(p, instance));
    let (mut vm, vm_status) = match detected {
        Ok(v) => (Some(v), "ok"),
        Err(code) => (None, code),
    };
    // Manager settings remain readable even when the headless process
    // can't be opened or verified. Never relax process validation.
    let mut trial = None;
    let limits = selected
        .as_ref()
        .filter(|p| named(p) && is_netease(p))
        .and_then(|path| {
            let exe = Exe(path.clone(), instance);
            for opt in ["-aw", "-a"] {
                let Ok(raw) = exe.raw(&["setting", "-v", instance.id(), opt], 3) else {
                    continue;
                };
                let Ok(v) = parse(&raw, instance) else {
                    continue;
                };
                let result = crate::core::frame_limits(&v);
                if result.0.is_some() {
                    if focus && target == 60 {
                        trial = crate::core::pace::Trial::from_settings(
                            &v,
                            path,
                            instance,
                            &exe.game(),
                            system(Mode::Auto).hz,
                        );
                    }
                    return Some((result, crate::core::renderer(&v)));
                }
            }
            None
        });
    let ((cap, dynamic, sync), renderer) = limits.unwrap_or_default();
    let renderer = renderer.as_deref().unwrap_or_default();
    let observed_cap = cap;
    let bit = |v: Option<bool>| v.map(|b| u8::from(b).to_string()).unwrap_or_default();
    let instance_id = instance.id();
    let cap = cap.map(|c| c.to_string()).unwrap_or_default();
    let observed_dynamic = dynamic;
    let dynamic = bit(dynamic);
    let mut min_avail = u64::MAX;
    let mut cpu_peak = 0.;
    let mut cpu_sum = 0.;
    let mut count = 0;
    let mut disk: Option<f64> = None;
    let mut working = 0;
    let (mut q, mut counter) = (0, 0);
    let mut processors = Vec::new();
    let mut extra = metrics::Counters::default();
    let mut hosts = Vec::with_capacity(30);
    let mut peak_logical = None::<u32>;
    unsafe {
        if PdhOpenQueryW(null(), 0, &mut q) == 0 {
            extra = metrics::Counters::attach(q);
            PdhAddEnglishCounterW(
                q,
                wide(r"\PhysicalDisk(_Total)\% Idle Time").as_ptr(),
                0,
                &mut counter,
            );
            if let Some(machine) = &mut vm {
                machine.add_gpu(q);
            }
            for i in 0..thread::available_parallelism()
                .map_or(1, |v| v.get())
                .min(64)
            {
                let mut handle = 0;
                let path = wide(&format!(r"\Processor({i})\% Processor Time"));
                if PdhAddEnglishCounterW(q, path.as_ptr(), 0, &mut handle) == 0 {
                    processors.push((i, handle));
                }
            }
            PdhCollectQueryData(q);
        }
    }
    let android = thread::spawn(move || sample_game(selected, instance));
    let mut prev = times();
    if let Some(machine) = &mut vm {
        machine.sample(prev.map(|t| t.1), false);
    }
    let mut rows = vec![
        "second,cpu_percent,available_mb,disk_busy_percent,launcher_working_set_kib,max_logical_cpu_percent,logical_cpu_id,mumu_cpu_percent,mumu_working_set_mb,mumu_busiest_gpu_engine_percent,mumu_above_normal,mumu_instance,mumu_fps_cap,mumu_dynamic_fps,ac_power,windows_ac_best,mumu_vsync,mumu_vm_status,focus_at_start,target_fps,cpu_mhz,page_reads_per_sec,mumu_renderer".to_string(),
    ];
    for n in 1..=30 {
        progress(&format!(
            "Проверка ПК · {} с. Переключитесь в игру и проедьте обычный маршрут.",
            31 - n
        ));
        thread::sleep(Duration::from_secs(1));
        let next = times();
        let cpu = prev.zip(next).and_then(|((i, t), (j, v))| {
            if v <= t {
                return None;
            }
            let pct = (100. - 100. * (j.saturating_sub(i)) as f64 / (v - t) as f64).clamp(0., 100.);
            count += 1;
            cpu_sum += pct;
            cpu_peak = f64::max(cpu_peak, pct);
            Some(pct.round() as u32)
        });
        prev = next;
        let mut gpu_ready = false;
        let mut busiest = None::<(u32, usize)>;
        let mut busy = None;
        unsafe {
            let mut pm: PROCESS_MEMORY_COUNTERS = zeroed();
            if GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut pm,
                size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ) != 0
            {
                working = pm.WorkingSetSize / 1024
            }
            if q != 0 && PdhCollectQueryData(q) == 0 {
                gpu_ready = true;
                let read_value = |handle| {
                    let mut value: PDH_FMT_COUNTERVALUE = zeroed();
                    if handle == 0
                        || PdhGetFormattedCounterValue(
                            handle,
                            PDH_FMT_DOUBLE,
                            null_mut(),
                            &mut value,
                        ) != 0
                        || value.CStatus > 1
                    {
                        return None;
                    }
                    let n = value.Anonymous.doubleValue;
                    n.is_finite().then(|| n.clamp(0., 100.))
                };
                if let Some(idle) = read_value(counter) {
                    let b = 100. - idle;
                    disk = Some(disk.unwrap_or(0.).max(b));
                    busy = Some(b.round() as u32);
                }
                busiest = processors
                    .iter()
                    .filter_map(|&(id, h)| read_value(h).map(|v| (v.round() as u32, id)))
                    .max();
                if let Some((pct, _)) = busiest {
                    peak_logical = Some(pct.max(peak_logical.unwrap_or_default()));
                }
            }
        }
        let host = unsafe { extra.read(gpu_ready) };
        let free = host.free;
        if let Some(n) = free {
            min_avail = min_avail.min(n);
        }
        hosts.push(host);
        let sample = vm
            .as_mut()
            .map(|m| m.sample(next.map(|t| t.1), gpu_ready))
            .unwrap_or_default();
        let (ac, best) = crate::power::win::status();
        if ac != Some(true) || sample.boosted == Some(false) {
            trial = None;
        }
        rows.push(format!(
            "{n},{},{},{},{working},{},{},{},{},{},{},{instance_id},{cap},{dynamic},{},{},{},{vm_status},{},{target},{},{renderer}",
            cpu.map(|v| v.to_string()).unwrap_or_default(),
            free.map(|v| v.to_string()).unwrap_or_default(),
            busy.map(|v| v.to_string()).unwrap_or_default(),
            busiest.map(|v| v.0.to_string()).unwrap_or_default(),
            busiest.map(|v| v.1.to_string()).unwrap_or_default(),
            sample.cpu.map(|v| format!("{v:.1}")).unwrap_or_default(),
            sample.mb.map(|v| v.to_string()).unwrap_or_default(),
            sample.gpu.map(|v| format!("{v:.1}")).unwrap_or_default(),
            bit(sample.boosted),
            bit(ac),
            bit(best), bit(sync),u8::from(focus),host.fields()
        ));
    }
    if q != 0 {
        unsafe {
            PdhCloseQuery(q);
        }
    }
    let dir = root()?;
    let frames = android.join().unwrap_or_default();
    let cpu = if count == 0 {
        "н/д".into()
    } else {
        format!("{:.0}% (пик {cpu_peak:.0}%)", cpu_sum / (count as f64))
    };
    let d = disk.map(|x| format!("{x:.0}%")).unwrap_or("н/д".into());
    let ram = if min_avail == u64::MAX {
        "н/д".to_string()
    } else {
        format!("{min_avail} МБ")
    };
    let logical = peak_logical
        .map(|v| format!("Пик потока ЦП {v}%"))
        .unwrap_or_else(|| "Потоки ЦП н/д".into());
    let rendered = frames
        .summary()
        .map(|(fps, p95, _)| format!("Игра в Android · {fps:.1} FPS · P95 {p95:.1} мс"))
        .unwrap_or_else(|| format!("Игра · {}", frames.reason));
    let cap_text = match observed_cap {
        Some(value) if value != target => {
            format!("MuMu {value} / цель {target} · перезапустите MuMu")
        }
        Some(value) if sync == Some(true) => format!("Лимит {value} · VSync вкл."),
        Some(value) => format!("Лимит MuMu {value}"),
        None => "Лимит MuMu неизвестен".into(),
    };
    let detail = frames.detail().unwrap_or_default();
    let switch = |v: Option<bool>| match v {
        Some(true) => "вкл.",
        Some(false) => "выкл.",
        _ => "н/д",
    };
    let graphics = if renderer.is_empty() {
        "н/д"
    } else {
        renderer
    };
    let comparison = trial.and_then(|t| t.save(&dir, &frames));
    let comparison_text =
        comparison.unwrap_or("Для автоподбора нет сопоставимых данных. Настройки не изменены.");
    let report=format!("RuiLaunch · MuMu № {instance_id} · графика {graphics} · 30 с · цель {target} FPS\r\n{rendered}\r\n{detail}{comparison_text}\r\n{cap_text} · VSync {} · динамический FPS {}\r\nЦП {cpu} · {logical} · пик диска {d}\r\n{}",
        switch(sync),switch(observed_dynamic),crate::stability::report(&hosts));
    fs::create_dir_all(&dir).map_err(|_| "Не удалось создать папку отчётов.")?;
    for (name, data) in [
        ("frames.csv", frames.csv()),
        ("result.txt", report),
        ("load.csv", rows.join("\r\n")),
    ] {
        let path = dir.join(name);
        if path.is_file() {
            let _ = fs::copy(&path, dir.join(format!("previous-{name}")));
        }
        fs::write(path, data)
            .map_err(|_| "Не удалось записать отчёт. Закройте открытые CSV и повторите замер.")?;
    }
    if let Some(hint) = comparison {
        return Ok(format!("{rendered} · графика {graphics}\n{hint}"));
    }
    Ok(format!(
        "{rendered}  ·  {cap_text}\nЦП {cpu}  ·  {logical}  ·  Диск {d}  ·  Доступно от {ram}"
    ))
}

// Windows only. In an explicitly optimized, newly launched session on AC,
// remove an explicit EcoQoS execution-speed restriction if one was found.
// The change lives on this MuMu process only and disappears when it exits.
// No priority changes, affinity changes, global power plan or system writes.
fn unthrottle_vm(pid: u32, manager: &Path) -> bool {
    use windows_sys::Win32::System::Threading::*;
    if pid == 0 {
        return false;
    }
    unsafe {
        let mut power: SYSTEM_POWER_STATUS = zeroed();
        if GetSystemPowerStatus(&mut power) == 0 || power.ACLineStatus != 1 {
            return false;
        }
        let h = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION,
            0,
            pid,
        );
        if h.is_null() {
            return false;
        }
        let result = (|| -> Option<bool> {
            check_vm(h, manager).ok()?;
            let mut s = PROCESS_POWER_THROTTLING_STATE {
                Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                ControlMask: 0,
                StateMask: 0,
            };
            let size = size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32;
            let flag = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
            if GetProcessInformation(
                h,
                ProcessPowerThrottling,
                (&mut s as *mut PROCESS_POWER_THROTTLING_STATE).cast(),
                size,
            ) == 0
                || s.ControlMask & s.StateMask & flag == 0
            {
                return None;
            }

            s.StateMask &= !flag;
            if SetProcessInformation(
                h,
                ProcessPowerThrottling,
                (&s as *const PROCESS_POWER_THROTTLING_STATE).cast(),
                size,
            ) == 0
            {
                return None;
            }
            Some(
                GetProcessInformation(
                    h,
                    ProcessPowerThrottling,
                    (&mut s as *mut PROCESS_POWER_THROTTLING_STATE).cast(),
                    size,
                ) != 0
                    && s.StateMask & flag == 0,
            )
        })();
        CloseHandle(h);
        result.unwrap_or(false)
    }
}
fn is_netease(p: &Path) -> bool {
    let publisher = signer(p).unwrap_or_default().to_lowercase();
    publisher.contains("netease") || publisher.contains("网易") || publisher.contains("net ease")
}

unsafe fn check_vm(h: HANDLE, manager: &Path) -> Result<(), &'static str> {
    check_process(h, manager, false)
}
unsafe fn check_process(h: HANDLE, manager: &Path, player: bool) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Threading::*;
    let mut buf = [0u16; 4096];
    let mut len = buf.len() as u32;
    if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) == 0 {
        return Err("image_unavailable");
    }
    let vm = PathBuf::from(data_string(&buf));
    let exe = vm
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let allowed = if player {
        matches!(
            exe.as_str(),
            "mumuplayer.exe" | "mumunxmain.exe" | "nemuplayer.exe"
        )
    } else {
        matches!(
            exe.as_str(),
            "mumuvmmheadless.exe" | "mumuheadless.exe" | "nemuheadless.exe"
        )
    };
    if !allowed {
        return Err("vm_name");
    }
    let root = install_root(manager)
        .ok_or("vm_path")?
        .canonicalize()
        .map_err(|_| "vm_path")?;
    if root.parent().is_none() || !vm.canonicalize().is_ok_and(|f| f.starts_with(&root)) {
        return Err("vm_path");
    }
    if !is_netease(&vm) {
        return Err("vm_signature");
    }
    Ok(())
}
fn install_root(manager: &Path) -> Option<&Path> {
    let dir = manager.parent()?;
    let name = |p: &Path| {
        p.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let dir = if matches!(name(dir).as_str(), "bin" | "sdk" | "nx_main")
        && name(dir.parent()?) == "shell"
    {
        dir.parent()?
    } else {
        dir
    };
    if matches!(name(dir).as_str(), "shell" | "nx_main") {
        dir.parent()
    } else {
        Some(dir)
    }
}
#[cfg(test)]
#[test]
fn manager_subfolders_do_not_require_vm_inside_shell() {
    for folder in [
        "shell",
        "nx_main",
        "shell/bin",
        "shell/sdk",
        "shell/nx_main",
    ] {
        let base = Path::new("vendor/MuMuPlayer");
        assert_eq!(
            install_root(&base.join(folder).join("MuMuManager.exe")),
            Some(base)
        );
    }
}
use windows_sys::Win32::System::Threading::{
    GetPriorityClass, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
};
// Keep the verified process handle, never reopen a reused PID to restore priority.
struct Priority(isize);
impl Priority {
    fn active(&self) -> bool {
        unsafe {
            let h = self.0 as HANDLE;
            let mut code = 0;
            windows_sys::Win32::System::Threading::GetExitCodeProcess(h, &mut code) != 0
                && code == STILL_ACTIVE as u32
                && GetPriorityClass(h) == ABOVE_NORMAL_PRIORITY_CLASS
        }
    }
    fn restore(&self) -> bool {
        if !self.active() {
            return true;
        }
        unsafe { SetPriorityClass(self.0 as HANDLE, NORMAL_PRIORITY_CLASS) != 0 && !self.active() }
    }
}
impl Drop for Priority {
    fn drop(&mut self) {
        self.restore();
        unsafe {
            CloseHandle(self.0 as HANDLE);
        }
    }
}
pub fn open_reports() -> Res<()> {
    let dir = root()?;
    fs::create_dir_all(&dir).map_err(|_| "Нет доступа к папке отчётов.")?;
    let mut buf = [0u16; 32768];
    let len = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len == 0 || len >= buf.len() {
        return Err("Проводник недоступен.".into());
    }
    let path = PathBuf::from(data_string(&buf[..len])).join("explorer.exe");
    Command::new(path)
        .arg(dir)
        .spawn()
        .map_err(|_| "Не удалось открыть папку.")?;
    Ok(())
}
pub struct Focus {
    monitor: Option<std::sync::mpsc::Sender<()>>,
    power: Option<crate::power::Boost<crate::power::win::Windows>>,
    instance: Instance,
    priority: Option<Priority>,
    speed: Vec<qos::Lease>,
    path: PathBuf,
    pid: Option<u32>,
    checked: Instant,
    check: Option<std::sync::mpsc::Receiver<bool>>,
    missed: bool,
}
impl Focus {
    pub fn start_monitor(&mut self) {
        self.monitor = Some(metrics::automatic(self.instance));
    }
    pub fn optimizations(&self) -> String {
        let priority = if self.priority.is_some() {
            "приоритет ↑"
        } else {
            "приоритет без изменений"
        };
        if self.speed.is_empty() {
            priority.to_owned()
        } else {
            format!("{priority} · HighQoS × {}", self.speed.len())
        }
    }
    fn restore_speed(&mut self) -> bool {
        self.speed.retain_mut(|lease| !lease.restore());
        self.speed.is_empty()
    }
    pub fn power_status(&self) -> &'static str {
        self.power
            .as_ref()
            .map(|b| b.description)
            .unwrap_or("питание без изменений")
    }
    pub fn restore(&mut self) -> bool {
        let power_ok = self.power.as_mut().is_none_or(|b| b.restore());
        let speed_ok = self.restore_speed();
        self.priority.as_ref().is_none_or(Priority::restore) && power_ok && speed_ok
    }

    // A cheap local handle check detects VM shutdown. Check for an Android
    // app exit less often, off the UI thread, tolerating one missed reply.
    pub fn active(&mut self, allow_query: bool) -> bool {
        use std::sync::mpsc::TryRecvError;
        if let Some(b) = &mut self.power {
            b.poll();
        }
        if !self.speed.is_empty() && !crate::power::Modes::on_ac(&crate::power::win::Windows) {
            self.restore_speed();
        }
        if self.priority.as_ref().is_some_and(|p| !p.active()) {
            return false;
        }
        if let Some(rx) = &self.check {
            let present = match rx.try_recv() {
                Ok(b) => b,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => false,
            };
            self.check = None;
            if !present && self.missed {
                return false;
            }
            self.missed = !present;
            self.checked = Instant::now();
        }
        let wait = if self.missed { 5 } else { 30 };
        if allow_query && self.checked.elapsed() >= Duration::from_secs(wait) {
            let path = self.path.clone();
            let pid = self.pid;
            let live_handle = self.priority.is_some();
            let instance = self.instance;
            let (tx, rx) = std::sync::mpsc::channel();
            self.check = Some(rx);
            thread::spawn(move || {
                let m = Exe(path, instance);
                let ok = named(&m.0)
                    && is_netease(&m.0)
                    && if live_handle || pid.is_none() {
                        // The original process handle is checked on each timer tick.
                        crate::core::game_running(&m)
                    } else {
                        crate::core::game_session(&m).is_ok_and(|now| now == pid)
                    };
                let _ = tx.send(ok);
            });
        }
        true
    }
}
fn try_priority(handle: &std::os::windows::io::OwnedHandle) -> Option<Priority> {
    use std::os::windows::io::{AsRawHandle, IntoRawHandle};
    let copy = handle.try_clone().ok()?;
    let h = copy.as_raw_handle();
    unsafe {
        if GetPriorityClass(h) != NORMAL_PRIORITY_CLASS
            || SetPriorityClass(h, ABOVE_NORMAL_PRIORITY_CLASS) == 0
        {
            return None;
        }
    }
    let guard = Priority(copy.into_raw_handle() as isize);
    guard.active().then_some(guard)
}
pub fn focus(m: Exe) -> Res<Focus> {
    let ids = crate::core::session(&m)?;
    let vm = ids.vm.and_then(|pid| qos::verified(&m, pid, None));
    let player = ids
        .player
        .and_then(|(pid, hwnd)| qos::verified(&m, pid, Some(hwnd)));
    // Signatures may take time. Revalidate the game and manager's mapping
    // before applying either policy, while holding the original handles.
    let now = if vm.is_some() || player.is_some() {
        crate::core::session(&m)?
    } else {
        ids
    };
    let pid = now.vm;
    let vm = vm.filter(|_| ids.vm == now.vm);
    let player = player.filter(|_| ids.player == now.player);
    let priority = vm.as_ref().and_then(try_priority);
    let mut speed = Vec::new();
    if crate::power::Modes::on_ac(&crate::power::win::Windows) {
        for h in [vm, player].into_iter().flatten() {
            if let Some(lease) = qos::Lease::begin(h) {
                speed.push(lease);
            }
        }
    }
    let power = root().ok().map(|dir| {
        crate::power::Boost::start(crate::power::win::Windows, dir.join("power-ac.txt"))
    });
    Ok(Focus {
        monitor: None,
        power,
        priority,
        speed,
        instance: m.1,
        path: m.0,
        pid,
        checked: Instant::now(),
        check: None,
        missed: false,
    })
}

#[cfg(test)]
#[test]
fn focus_restores_child_priority() {
    use windows_sys::Win32::System::Threading::*;
    let mut child = Command::new("where.exe")
        .arg("/?")
        .stdout(Stdio::null())
        .creation_flags(CREATE_SUSPENDED | NORMAL_PRIORITY_CLASS)
        .spawn()
        .unwrap();
    let result = unsafe {
        let handle = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION,
            0,
            child.id(),
        );
        let guard = Priority(handle as isize);
        let set = SetPriorityClass(handle, ABOVE_NORMAL_PRIORITY_CLASS);
        let changed = GetPriorityClass(handle);
        let mut focus = Focus {
            monitor: None,
            power: None,
            instance: Instance::Main,
            priority: Some(guard),
            speed: Vec::new(),
            path: PathBuf::new(),
            pid: Some(child.id()),
            checked: Instant::now(),
            check: None,
            missed: false,
        };
        // A single missed query shouldn't cancel focus. After recovery,
        // two successive failures should cancel and restore priority.
        for (ok, active) in [(false, true), (true, true), (false, true), (false, false)] {
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(ok).unwrap();
            focus.check = Some(rx);
            assert_eq!(focus.active(false), active);
        }
        drop(focus);
        use std::os::windows::io::AsRawHandle;
        (set, changed, GetPriorityClass(child.as_raw_handle()))
    };
    let _ = child.kill();
    let _ = child.wait();
    assert_ne!(result.0, 0);
    assert_eq!(
        (result.1, result.2),
        (ABOVE_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS)
    );
}
