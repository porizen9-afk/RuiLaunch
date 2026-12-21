// Keep the original process object. Only take ownership of Windows' execution
// speed bit. Timer resolution and any future flags belong to other software.
use super::{check_process, Exe};
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::{
    Foundation::HANDLE, System::Threading::*, UI::WindowsAndMessaging::GetWindowThreadProcessId,
};

pub(super) fn verified(m: &Exe, pid: u32, window: Option<usize>) -> Option<OwnedHandle> {
    unsafe {
        let handle = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION,
            0,
            pid,
        );
        if handle.is_null() {
            return None;
        }
        let owned = OwnedHandle::from_raw_handle(handle);
        check_process(handle, &m.0, window.is_some()).ok()?;
        if let Some(hwnd) = window {
            let mut actual = 0;
            if GetWindowThreadProcessId(hwnd as _, &mut actual) == 0 || actual != pid {
                return None;
            }
        }
        Some(owned)
    }
}

const SPEED: u32 = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
type State = PROCESS_POWER_THROTTLING_STATE;
const SIZE: u32 = size_of::<State>() as u32;

fn read(h: HANDLE) -> Option<State> {
    let mut s = State {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: 0,
        StateMask: 0,
    };
    (unsafe {
        GetProcessInformation(
            h,
            ProcessPowerThrottling,
            (&mut s as *mut State).cast(),
            SIZE,
        )
    } != 0
        && s.Version == PROCESS_POWER_THROTTLING_CURRENT_VERSION)
        .then_some(s)
}
fn write(h: HANDLE, s: &State) -> bool {
    unsafe {
        SetProcessInformation(h, ProcessPowerThrottling, (s as *const State).cast(), SIZE) != 0
    }
}

#[derive(Copy, Clone, PartialEq, Debug)]
struct Speed(u32, u32);
const HIGH: Speed = Speed(SPEED, 0);
impl Speed {
    fn from(s: &State) -> Self {
        Self(s.ControlMask & SPEED, s.StateMask & SPEED)
    }
    fn apply(self, mut s: State) -> State {
        s.ControlMask = (s.ControlMask & !SPEED) | self.0;
        s.StateMask = (s.StateMask & !SPEED) | self.1;
        s
    }
}
pub(super) struct Lease {
    handle: OwnedHandle,
    old: Option<Speed>,
}
impl Lease {
    pub(super) fn begin(handle: OwnedHandle) -> Option<Self> {
        let h = handle.as_raw_handle();
        let s = read(h)?;
        let prior = Speed::from(&s);
        if prior == HIGH || prior == Speed(0, SPEED) {
            return None;
        }
        if !write(h, &HIGH.apply(s)) {
            return None;
        }
        let lease = Self {
            handle,
            old: Some(prior),
        };
        read(h)
            .is_some_and(|s| Speed::from(&s) == HIGH)
            .then_some(lease)
    }
    pub(super) fn restore(&mut self) -> bool {
        let Some(old) = self.old else { return true };
        let h = self.handle.as_raw_handle();
        let mut code = 0;
        let exited =
            unsafe { GetExitCodeProcess(h, &mut code) != 0 && code != super::STILL_ACTIVE as u32 };
        if !exited {
            let Some(current) = read(h) else { return false };
            // If Windows or the user selected another policy in the meantime, leave it.
            if Speed::from(&current) == HIGH
                && (!write(h, &old.apply(current))
                    || !read(h).is_some_and(|s| Speed::from(&s) == old))
            {
                return false;
            }
        }
        self.old = None;
        true
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.restore();
    }
}

#[test]
fn execution_speed_preserves_unrelated_policy_bits() {
    for old in [Speed(0, 0), Speed(SPEED, SPEED)] {
        let initial = old.apply(State {
            Version: 1,
            ControlMask: 4,
            StateMask: 4,
        });
        let mut active = HIGH.apply(initial);
        assert_eq!((active.ControlMask, active.StateMask), (4 | SPEED, 4));
        active.StateMask = 0;
        let restored = old.apply(active);
        assert_eq!(
            (restored.ControlMask, restored.StateMask),
            (4 | old.0, old.1)
        );
    }
}
#[test]
fn restores_windows_execution_speed_on_a_child_process() {
    use std::{os::windows::process::CommandExt, process::Command};
    let mut child = Command::new("where.exe")
        .arg("/?")
        .creation_flags(CREATE_SUSPENDED)
        .spawn()
        .unwrap();
    let h = child.as_raw_handle();
    let before = read(h).as_ref().map(Speed::from);
    let cloned = unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(h) }
        .try_clone_to_owned()
        .unwrap();
    let lease = Lease::begin(cloned);
    let during = read(h).as_ref().map(Speed::from);
    let changed = lease.is_some();
    drop(lease);
    let after = read(h).as_ref().map(Speed::from);
    let _ = child.kill();
    let _ = child.wait();
    if changed {
        assert_eq!(during, Some(HIGH));
    }
    assert_eq!(after, before);
}
