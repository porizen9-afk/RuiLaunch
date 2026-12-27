//! Windows/ETW display timing of a verified MuMu window. Kept completely
//! separate from game-surface measurements, including all tuning decisions.
use super::*;
use std::os::windows::{
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use windows_sys::Win32::{System::Threading::*, UI::WindowsAndMessaging::*};
const DIGEST: [u8; 32] = [
    0x80, 0x9c, 0x33, 0x96, 0x27, 0x13, 0x6c, 0xb6, 0x18, 0xb1, 0xc7, 0x02, 0xa3, 0x30, 0x04, 0x56,
    0x14, 0xd9, 0x0b, 0xed, 0x42, 0xa9, 0xa4, 0xc7, 0x4f, 0x0d, 0x81, 0x7d, 0x81, 0x42, 0x84, 0x5a,
];

fn window(exe: &Exe) -> Option<(u32, OwnedHandle)> {
    let v = parse(&exe.raw(&["info", "-v", exe.1.id()], 3).ok()?, exe.1).ok()?;
    let ids = crate::core::session_ids(&v, exe.1);
    let (pid, hwnd) = ids.player?;
    unsafe {
        let mut actual = 0;
        if GetWindowThreadProcessId(hwnd as _, &mut actual) == 0 || actual != pid {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let owner = OwnedHandle::from_raw_handle(h);
        check_process(h, &exe.0, true).ok()?;
        Some((pid, owner))
    }
}

fn display(data: &str, pid: u32) -> Option<(f64, usize)> {
    let mut lines = data.lines();
    let head = lines.find(|l| l.to_ascii_lowercase().contains("processid"))?;
    let idx = |name: &str| {
        head.split(',')
            .position(|x| x.trim().eq_ignore_ascii_case(name))
    };
    let (id, swap, ms) = (
        idx("ProcessID")?,
        idx("SwapChainAddress")?,
        idx("MsBetweenDisplayChange").or_else(|| idx("DisplayedTime"))?,
    );
    let mut streams = std::collections::BTreeMap::new();
    for line in lines {
        let cols: Vec<_> = line.split(',').collect();
        if cols.get(id).and_then(|v| v.trim().parse::<u32>().ok()) != Some(pid) {
            continue;
        }
        let Some(chain) = cols.get(swap) else {
            continue;
        };
        let Some(t) = cols.get(ms).and_then(|v| v.trim().parse::<f64>().ok()) else {
            continue;
        };
        if t > 0. && t.is_finite() {
            let item = streams.entry(*chain).or_insert((0usize, 0.0));
            item.0 += 1;
            item.1 += t;
        }
    }
    let (n, sum) = streams.into_values().max_by_key(|r| r.0)?;
    (n >= 20 && sum >= 1000.).then_some((1000. * n as f64 / sum, n))
}

fn run(exe: Exe) -> Res<String> {
    if !named(&exe.0) || !is_netease(&exe.0) {
        return Err("MuMu не проверен".into());
    }
    let (pid, owner) = window(&exe).ok_or("Не подтверждены окно и PID MuMu")?;
    let path = env::current_exe()
        .ok()
        .and_then(|p| Some(p.parent()?.join("tools/PresentMon.exe")))
        .ok_or("Нет пути к CLI")?;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .map_err(|_| "Нет tools/PresentMon.exe")?;
    let mut raw = Vec::new();
    (&mut file)
        .take(2_000_000)
        .read_to_end(&mut raw)
        .map_err(|_| "Ошибка чтения CLI")?;
    let mut hash = [0; 32];
    let mut n = 32;
    if unsafe {
        CryptHashCertificate2(
            wide("SHA256").as_ptr(),
            0,
            null(),
            raw.as_ptr(),
            raw.len() as u32,
            hash.as_mut_ptr(),
            &mut n,
        )
    } == 0
        || n != 32
        || hash != DIGEST
    {
        return Err("Контрольная сумма PresentMon не совпала".into());
    }
    let mut child = Command::new(&path)
        .args([
            "--process_id",
            &pid.to_string(),
            "--session_name",
            &format!("RuiLaunch-{}", std::process::id()),
            "--output_stdout",
            "--no_console_stats",
            "--no_track_gpu",
            "--no_track_input",
            "--exclude_dropped",
            "--timed",
            "25",
            "--terminate_after_timed",
        ])
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Не удалось запустить PresentMon")?;
    drop(file);
    let stdout = child.stdout.take().ok_or("Нет потока ETW")?;
    let pipe = thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stdout.take(8 * 1024 * 1024).read_to_end(&mut b);
        b
    });
    if unsafe { WaitForSingleObject(child.as_raw_handle(), 32000) } != WAIT_OBJECT_0 {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Таймаут PresentMon".into());
    }
    let status = child.wait().map_err(|_| "Ошибка ожидания ETW")?;
    if !status.success() {
        return Err(format!(
            "PresentMon завершился с кодом {status}. Проверьте доступ к ETW."
        ));
    }
    let mut code = 0;
    if unsafe { GetExitCodeProcess(owner.as_raw_handle(), &mut code) } == 0
        || code != STILL_ACTIVE as u32
    {
        return Err("Окно MuMu завершилось".into());
    }
    let csv = pipe.join().map_err(|_| "Ошибка чтения CSV PresentMon")?;
    let (hz, n) = display(&String::from_utf8_lossy(&csv), pid)
        .ok_or("В ETW нет достаточно длинной серии показанных кадров окна MuMu")?;
    Ok(format!("{hz:.1} FPS · {n} интервалов · PID {pid}"))
}

pub(super) fn measure(path: Option<PathBuf>, instance: Instance) -> String {
    let Some(path) = path else {
        return "MuMu не найден".into();
    };
    run(Exe(path, instance)).unwrap_or_else(|e| format!("н/д · {e}"))
}

#[test]
fn separate_display_streams_and_never_treat_present_calls_as_displayed() {
    let mut s = "ProcessID,SwapChainAddress,MsBetweenDisplayChange,MsBetweenPresents\n".to_string();
    for _ in 0..100 {
        s.push_str("3,a,20,7\n4,b,10,5\n3,a,NA,5\n")
    }
    s.push_str("3,overlay,10,8\n");
    assert_eq!(display(&s, 3), Some((50., 100)));
    assert_eq!(display(&s, 2), None);
    assert_eq!(
        display("ProcessID,SwapChainAddress,MsBetweenPresents\n3,a,10", 3),
        None
    );
}
