//! Temporary AC power mode for the lifetime of a verified MuMu game session.
//! The DC setting and the underlying power plan are never written.
use std::{fs, io::Write, path::PathBuf};
const BEST: u128 = 0xded574b5_45a0_4f42_8737_46345c09c238;
const EFFICIENT: u128 = 0x961cc777_2547_4f9d_8174_7d86181b8a7a;
const PERFORMANCE: u128 = 0x3af9b8d9_7c97_431d_ad78_34a8bfea439f;
fn known(mode: u128) -> bool {
    matches!(mode, 0 | EFFICIENT | PERFORMANCE)
}
pub trait Modes {
    fn on_ac(&self) -> bool;
    fn read(&self) -> Option<u128>;
    fn write(&self, mode: u128) -> bool;
}

pub struct Boost<T: Modes> {
    api: T,
    file: PathBuf,
    prior: Option<u128>,
    pub description: &'static str,
}

impl<T: Modes> Boost<T> {
    pub fn start(api: T, file: PathBuf) -> Self {
        let mut session = Self {
            api,
            file,
            prior: None,
            description: "питание без изменений",
        };
        if !session.api.on_ac() {
            session.description = "от батареи";
            return session;
        }
        let Some(old) = session.api.read() else {
            return session;
        };
        if old == BEST {
            session.description = "макс. производительность";
            return session;
        }
        if !known(old) {
            return session;
        }
        // Preserve the original value first. Never overwrite a pending recovery.
        let Ok(mut f) = fs::File::create_new(&session.file) else {
            return session;
        };
        let saved = write!(f, "{old:032x}").and_then(|_| f.sync_all()).is_ok();
        drop(f);
        if !saved || !session.api.on_ac() || session.api.read() != Some(old) {
            let _ = fs::remove_file(&session.file);
            return session;
        }
        session.prior = Some(old);
        if session.api.write(BEST) && session.api.read() == Some(BEST) {
            session.description = "макс. производительность";
        } else {
            session.restore();
        }
        session
    }
    pub fn owns_mode(&self) -> bool {
        self.prior.is_some()
    }
    pub fn poll(&mut self) {
        if self.prior.is_some() && !self.api.on_ac() {
            self.restore();
        }
    }
    pub fn restore(&mut self) -> bool {
        let Some(old) = self.prior else { return true };
        let Some(current) = self.api.read() else {
            return false;
        };
        // Respect any subsequent manual change.
        if current == BEST && (!self.api.write(old) || self.api.read() != Some(old)) {
            return false;
        }
        self.prior = None;
        let _ = fs::remove_file(&self.file);
        true
    }
}
impl<T: Modes> Drop for Boost<T> {
    fn drop(&mut self) {
        self.restore();
    }
}

pub fn recover(api: impl Modes, file: PathBuf, ask: impl FnOnce() -> bool) {
    let Ok(data) = fs::read_to_string(&file) else {
        return;
    };
    let Ok(old) = u128::from_str_radix(&data, 16) else {
        return;
    };
    if !known(old) {
        return;
    }
    let Some(now) = api.read() else { return };
    if now == BEST
        && ask()
        && api.read() == Some(BEST)
        && (!api.write(old) || api.read() != Some(old))
    {
        return;
    }
    let _ = fs::remove_file(file);
}

#[cfg(windows)]
pub mod win {
    use super::*;
    use std::{
        mem::{transmute, zeroed},
        ptr::null_mut,
        sync::OnceLock,
    };
    use windows_sys::{
        core::GUID,
        Win32::System::{LibraryLoader::*, Power::*},
    };
    type Getter = unsafe extern "system" fn(*mut GUID) -> u32;
    type Setter = unsafe extern "system" fn(*const GUID) -> u32;
    // Windows 11 SDK powrprof.h. Resolve at runtime to keep Windows 10 usable.
    fn functions() -> Option<(Getter, Setter)> {
        static API: OnceLock<Option<(Getter, Setter)>> = OnceLock::new();
        *API.get_or_init(|| unsafe {
            let dll = LoadLibraryExW(
                windows_sys::core::w!("powrprof.dll"),
                null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if dll.is_null() {
                return None;
            }
            let get = GetProcAddress(dll, c"PowerGetUserConfiguredACPowerMode".as_ptr().cast())?;
            let set = GetProcAddress(dll, c"PowerSetUserConfiguredACPowerMode".as_ptr().cast())?;
            Some((
                transmute::<unsafe extern "system" fn() -> isize, Getter>(get),
                transmute::<unsafe extern "system" fn() -> isize, Setter>(set),
            ))
        })
    }
    pub fn status() -> (Option<bool>, Option<bool>) {
        let ac = unsafe {
            let mut s: SYSTEM_POWER_STATUS = zeroed();
            (GetSystemPowerStatus(&mut s) != 0 && s.ACLineStatus <= 1)
                .then_some(s.ACLineStatus == 1)
        };
        (ac, Windows.read().map(|m| m == BEST))
    }
    pub struct Windows;
    impl Modes for Windows {
        fn on_ac(&self) -> bool {
            unsafe {
                let mut status: SYSTEM_POWER_STATUS = zeroed();
                GetSystemPowerStatus(&mut status) != 0 && status.ACLineStatus == 1
            }
        }
        fn read(&self) -> Option<u128> {
            let get = functions()?.0;
            let mut id = GUID::from_u128(0);
            if unsafe { get(&mut id) } != 0 {
                return None;
            }
            Some(
                (id.data1 as u128) << 96
                    | (id.data2 as u128) << 80
                    | (id.data3 as u128) << 64
                    | u64::from_be_bytes(id.data4) as u128,
            )
        }
        fn write(&self, mode: u128) -> bool {
            functions().is_some_and(|(_, set)| unsafe { set(&GUID::from_u128(mode)) == 0 })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    struct Fake {
        mode: Cell<u128>,
        ac: Cell<bool>,
        writes: Cell<u32>,
        blocked: bool,
    }
    impl Default for Fake {
        fn default() -> Self {
            Self {
                mode: Cell::new(EFFICIENT),
                ac: Cell::new(true),
                writes: Cell::new(0),
                blocked: false,
            }
        }
    }
    impl Modes for &Fake {
        fn on_ac(&self) -> bool {
            self.ac.get()
        }
        fn read(&self) -> Option<u128> {
            Some(self.mode.get())
        }
        fn write(&self, v: u128) -> bool {
            self.writes.set(self.writes.get() + 1);
            if self.blocked {
                return false;
            }
            self.mode.set(v);
            true
        }
    }
    fn file(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("rui-power-{}-{tag}", std::process::id()))
    }
    #[test]
    fn boosts_and_restores_on_unplug_and_exit() {
        let fake = Fake::default();
        let f = file("exit");
        {
            let mut boost = Boost::start(&fake, f.clone());
            assert_eq!(fake.mode.get(), BEST);
            fake.ac.set(false);
            boost.poll();
            assert_eq!(fake.mode.get(), EFFICIENT);
        }
        fake.ac.set(true);
        drop(Boost::start(&fake, f.clone()));
        assert_eq!(fake.mode.get(), EFFICIENT);
        assert!(!f.exists());
    }
    #[test]
    fn manual_change_wins() {
        let fake = Fake::default();
        let b = Boost::start(&fake, file("manual"));
        fake.mode.set(0);
        drop(b);
        assert_eq!(fake.mode.get(), 0);
        assert_eq!(fake.writes.get(), 1);
    }
    #[test]
    fn skip_battery_unknown_best_and_rejected() {
        let mut fake = Fake::default();
        let f = file("skip");
        for (ac, mode) in [(false, 0), (true, 123), (true, BEST)] {
            fake.ac.set(ac);
            fake.mode.set(mode);
            drop(Boost::start(&fake, f.clone()));
            assert_eq!(fake.writes.get(), 0);
        }
        fake.blocked = true;
        fake.mode.set(0);
        drop(Boost::start(&fake, f.clone()));
        assert_eq!(fake.mode.get(), 0);
        assert!(!f.exists());
    }
    #[test]
    fn crash_recovery_requires_confirmation() {
        let fake = Fake::default();
        fake.mode.set(BEST);
        let f = file("recover");
        for answer in [false, true] {
            fs::write(&f, format!("{EFFICIENT:032x}")).unwrap();
            recover(&fake, f.clone(), || answer);
            assert_eq!(fake.mode.get(), if answer { EFFICIENT } else { BEST });
            assert!(!f.exists());
        }
    }
}
