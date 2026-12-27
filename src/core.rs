//! The only interface to the emulator is MuMuManager. No direct writes to VM files.
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const BLACK: &str = "com.launcher.brgame";
pub const PLAY: &str = "com.android.vending";
pub type Res<T> = Result<T, String>;
type Values = BTreeMap<String, String>;
const FPS: &str = "max_frame_rate";
const CPU: &str = "performance_cpu.custom";
const RAM: &str = "performance_mem.custom";
const PERF: &str = "performance_mode";
const MODE: &str = "resolution_mode";
const W: &str = "resolution_width.custom";
const H: &str = "resolution_height.custom";
const DPI: &str = "resolution_dpi.custom";
const DYNAMIC: &str = "dynamic_adjust_frame_rate";
const SYNC: &str = "vertical_sync";
const RENDER: &str = "renderer_mode";
mod graphics;
pub mod pace;
pub use graphics::{renderer, Graphics};
const KEYS: [&str; 11] = [FPS, CPU, RAM, PERF, W, H, DPI, MODE, DYNAMIC, SYNC, RENDER];

#[derive(Debug, Clone, Copy)]
pub struct Profile {
    pub mode: Mode,
    pub on_ac: bool,
    pub hz: u32,
    pub graphics: Graphics,
    pub vsync: Option<bool>,
    pub fps: u32,
    pub cores: u32,
    pub gb: u32,
    pub resolution: Option<(u32, u32, u32)>,
}
#[derive(Copy, Clone, PartialEq, Debug)]
pub enum Mode {
    Auto,
    Steady,
    Fast,
    Balanced,
    Turbo,
    Native,
    Stable60,
    Quality,
    Eco,
    Custom,
}
impl Mode {
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Steady,
            Self::Steady => Self::Fast,
            Self::Fast => Self::Balanced,
            Self::Balanced => Self::Turbo,
            Self::Turbo => Self::Native,
            Self::Native => Self::Stable60,
            Self::Stable60 => Self::Quality,
            Self::Quality => Self::Eco,
            Self::Eco => Self::Custom,
            Self::Custom => Self::Auto,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Авто",
            Self::Steady => "Ровный",
            Self::Fast => "720p",
            Self::Balanced => "648p",
            Self::Turbo => "90 FPS",
            Self::Native => "Без VSync",
            Self::Stable60 => "Стаб. 60",
            Self::Quality => "Качество",
            Self::Eco => "Эко",
            Self::Custom => "Свой",
        }
    }
}
/// Choose a cadence near the stated floor of 40 frames/sec. This is a cap, not measured FPS.
pub fn plan(cores: u32, ram_mb: u64, battery: bool, hz: u32, mode: Mode) -> Profile {
    let low = ram_mb < 6100;
    let actual = if (48..=500).contains(&hz) { hz } else { 60 };
    let stable = (actual as f64 / ((actual as f64 / 40.0).round().max(2.0))).round() as u32;
    let stable = stable.clamp(30, 48);
    let fps = match mode {
        Mode::Steady => stable,
        Mode::Fast | Mode::Balanced => 60,

        Mode::Auto | Mode::Native | Mode::Stable60 | Mode::Quality | Mode::Custom => 60,
        Mode::Eco => 30,
        Mode::Turbo => 90,
    };
    let resolution = match mode {
        Mode::Auto
        | Mode::Turbo
        | Mode::Native
        | Mode::Steady
        | Mode::Stable60
        | Mode::Quality
        | Mode::Custom
        | Mode::Eco => None,
        Mode::Fast => Some((1280, 720, 240)),
        Mode::Balanced => Some((1152, 648, 216)),
    };
    Profile {
        mode,
        on_ac: !battery,
        hz,
        graphics: Graphics::Keep,
        vsync: match (battery, mode, hz) {
            (false, Mode::Auto, 59 | 60) | (_, Mode::Stable60, _) => Some(true),
            (false, Mode::Native | Mode::Turbo, _) => Some(false),
            _ => None,
        },
        fps,
        cores: if mode != Mode::Eco && cores >= 6 && !low {
            4
        } else {
            2
        },
        gb: if low {
            2
        } else if ram_mb >= 11500 {
            4
        } else {
            3
        },
        resolution,
    }
}
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum Instance {
    #[default]
    Main,
    Second,
}
impl Instance {
    pub fn id(self) -> &'static str {
        match self {
            Self::Main => "0",
            Self::Second => "1",
        }
    }
    pub fn backup(self) -> &'static str {
        match self {
            Self::Main => "original.json",
            Self::Second => "original-1.json",
        }
    }
}
pub trait Manager {
    fn game(&self) -> String {
        BLACK.to_owned()
    }
    fn foreground(&self) -> Option<String> {
        None
    }

    fn installed(&self, _pkg: &str) -> bool {
        false
    }
    fn instance(&self) -> Instance;
    fn call(&self, args: &[&str]) -> Res<Value>;
    fn optimize_new_vm(&self, _pid: u32) -> bool {
        false
    }
}
fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Bool(_) | Value::Number(_) => Some(v.to_string()),
        Value::Object(m) => m.get("value").and_then(scalar),
        _ => None,
    }
}
fn field(v: &Value, k: &str) -> Option<String> {
    scalar(v.get(k)?)
}
fn flag(v: &Value, k: &str) -> Option<bool> {
    match field(v, k)?.as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}
pub fn parse(raw: &[u8], instance: Instance) -> Res<Value> {
    let unicode;
    let s = if raw.starts_with(&[0xff, 0xfe]) {
        unicode = String::from_utf16_lossy(
            &raw[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect::<Vec<_>>(),
        );
        std::borrow::Cow::Borrowed(unicode.as_str())
    } else {
        String::from_utf8_lossy(raw)
    };
    let s = s.trim().trim_start_matches('\u{feff}');
    if s.is_empty() {
        return Ok(Value::Null);
    }
    // Some releases add a banner before the JSON.
    let start = s
        .find(['{', '['])
        .ok_or("MuMuManager не вернул JSON. Проверьте версию MuMu.")?;
    let data: Value = serde_json::from_str(s[start..].trim())
        .map_err(|_| "Не удалось прочитать ответ MuMuManager.")?;
    let mut v = &data;
    for _ in 0..5 {
        for k in ["error_code", "errcode", "err_code"] {
            if let Some(c) = field(v, k) {
                if c != "0" {
                    return Err(format!(
                        "MuMu вернул ошибку {c}. Проверьте выбранный экземпляр."
                    ));
                }
            }
        }
        let next = v
            .get(instance.id())
            .or_else(|| v.get("data"))
            .or_else(|| v.get("result").filter(|x| x.is_object()))
            .or_else(|| v.get("settings"))
            .or_else(|| {
                v.as_array()
                    .filter(|a| a.len() == 1)
                    .and_then(|a| a.first())
            });
        match next {
            Some(child) => v = child,
            None => break,
        }
    }
    Ok(v.clone())
}
fn sane(k: &str, s: &str) -> bool {
    if k == RENDER {
        return graphics::valid(s);
    }
    if matches!(k, DYNAMIC | SYNC) {
        return matches!(s, "true" | "false" | "1" | "0");
    }
    if k == MODE || k == PERF {
        return !s.is_empty()
            && s.len() < 40
            && s.as_bytes()[0].is_ascii_alphanumeric()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    }
    s.len() < 24
        && s.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && s.parse::<f64>().is_ok_and(|n| (0.0..=32768.).contains(&n))
}
pub fn frame_limits(v: &Value) -> (Option<u32>, Option<bool>, Option<bool>) {
    (
        field(v, FPS)
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|n| (1.0..=1000.0).contains(n))
            .map(|n| n.round() as u32),
        flag(v, DYNAMIC),
        flag(v, SYNC),
    )
}
fn read(m: &impl Manager) -> Res<Values> {
    let v = m.call(&["setting", "-v", m.instance().id(), "-aw"])?;
    let mut out = Values::new();
    for k in KEYS {
        if let Some(val) = field(&v, k).filter(|s| sane(k, s)) {
            out.insert(k.into(), val);
        }
    }
    if !out.contains_key(FPS) {
        return Err("MuMu не отдал текущий лимит FPS. Настройки не изменены.".into());
    }
    Ok(out)
}
pub fn profile_key(m: &impl Manager) -> Res<Value> {
    let settings = read(m)?;
    if KEYS.iter().any(|key| !settings.contains_key(*key)) {
        return Err("Для сравнения нужна полная конфигурация MuMu.".into());
    }
    Ok(json!(settings))
}
fn same(a: &str, b: &str) -> bool {
    a == b || matches!((a.parse::<f64>(),b.parse::<f64>()),(Ok(x),Ok(y)) if (x-y).abs()<0.0001)
}
fn matches(v: &Values, desired: &Values) -> bool {
    desired.iter().all(|(k, y)| {
        v.get(k).is_some_and(|x| {
            if matches!(k.as_str(), DYNAMIC | SYNC) {
                matches!(x.as_str(), "1" | "true") == matches!(y.as_str(), "1" | "true")
            } else {
                same(x, y)
            }
        })
    })
}
fn write_checked(m: &impl Manager, keys: &Values) -> Res<()> {
    if keys.is_empty() {
        return Ok(());
    }
    let mut args = vec!["setting", "-v", m.instance().id()];
    for k in KEYS {
        if let Some(val) = keys.get(k) {
            args.extend(["-k", k, "-val", val]);
        }
    }
    let sent = m.call(&args);
    // Always check actual state, including partial writes and versions with
    // plain-text acknowledgments. Never start the VM with partial settings.
    if matches(&read(m)?, keys) {
        Ok(())
    } else {
        sent?;
        Err("MuMu не подтвердил новые значения.".into())
    }
}
fn info(m: &impl Manager) -> Res<Value> {
    let v = m.call(&["info", "-v", m.instance().id()])?;
    if field(&v, "index").is_some_and(|id| id != m.instance().id())
        || flag(&v, "is_process_started").is_none()
    {
        return Err("Выбранный экземпляр MuMu не найден. Проверьте номер.".into());
    }
    Ok(v)
}
fn stopped(m: &impl Manager) -> Res<()> {
    if flag(&info(m)?, "is_process_started") != Some(false) {
        return Err("Закройте MuMu и повторите. Принудительной остановки не будет.".into());
    }
    Ok(())
}
pub struct Store {
    pub file: PathBuf,
    pub identity: String,
}
fn snapshot(file: &Path, identity: &str) -> Res<Values> {
    let raw = fs::read(file).map_err(|_| "Резервная копия профиля не найдена.")?;
    let data: Value = serde_json::from_slice(&raw).map_err(|_| "Резервная копия повреждена.")?;
    if data["id"] != identity {
        return Err("Копия относится к другой установке MuMu. Настройки не изменены.".into());
    }
    let map: Values = serde_json::from_value(data["values"].clone())
        .map_err(|_| "Повреждены значения в копии.")?;
    if !map.contains_key(FPS)
        || map
            .iter()
            .any(|(k, v)| !KEYS.contains(&k.as_str()) || !sane(k, v))
    {
        return Err("Копия содержит неверные настройки.".into());
    }
    Ok(map)
}
impl Store {
    fn preserve(&self, old: &Values) -> Res<Values> {
        if self
            .file
            .try_exists()
            .map_err(|_| "Ошибка чтения локального профиля.")?
        {
            let mut original = snapshot(&self.file, &self.identity)?;
            // Extend old backups only with previously untouched switches.
            let count = original.len();
            for key in [DYNAMIC, SYNC, RENDER] {
                if let Some(value) = old.get(key) {
                    original
                        .entry(key.to_string())
                        .or_insert_with(|| value.clone());
                }
            }
            if original.len() == count {
                return Ok(original);
            }
            let temp = self
                .file
                .with_extension(format!("{}.tmp", std::process::id()));
            let tmp = Store {
                file: temp.clone(),
                identity: self.identity.clone(),
            };
            if temp.exists() {
                return Err("Временная копия профиля занята.".into());
            }
            if tmp.create(&original)? != original {
                return Err("Не удалось проверить новую резервную копию.".into());
            }
            fs::rename(&temp, &self.file)
                .map_err(|_| "Не удалось обновить копию. Старые значения сохранены.")?;
            return snapshot(&self.file, &self.identity);
        }
        self.create(old)
    }
    fn create(&self, old: &Values) -> Res<Values> {
        let raw = json!({"id":self.identity,"values":old}).to_string();
        let create = || -> std::io::Result<()> {
            if let Some(dir) = self.file.parent() {
                fs::create_dir_all(dir)?
            }
            let mut f = fs::File::create_new(&self.file)?;
            f.write_all(raw.as_bytes())?;
            f.sync_all()
        };
        create().map_err(|_| "Не удалось сохранить исходные настройки. Изменения отменены.")?;
        snapshot(&self.file, &self.identity)
    }
}
fn subset(old: &Values, keys: &Values) -> Values {
    old.iter()
        .filter(|(k, _)| keys.contains_key(*k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}
fn update(m: &impl Manager, old: &Values, goal: &Values) -> Res<bool> {
    if matches(old, goal) {
        return Ok(true);
    }
    stopped(m)?;
    if write_checked(m, goal).is_ok() {
        return Ok(true);
    }
    let prior = subset(old, goal);
    if read(m).is_ok_and(|v| matches(&v, &prior)) {
        return Ok(false);
    }
    stopped(m)?;
    write_checked(m, &prior)
        .map_err(|_| "MuMu применил часть параметров. Закройте его и нажмите «Вернуть профиль».")?;
    Ok(false)
}
pub fn restore(m: &impl Manager, b: &Store) -> Res<String> {
    stopped(m)?;
    let values = snapshot(&b.file, &b.identity)?;
    let now = read(m)?;
    if !values.keys().all(|k| now.contains_key(k)) {
        return Err("Изменились возможности MuMu. Копия сохранена.".into());
    }
    if !update(m, &now, &values)? {
        return Err("Не удалось восстановить профиль. Копия сохранена.".into());
    }
    fs::remove_file(&b.file).map_err(|_| "Параметры возвращены, но копия осталась на диске.")?;
    Ok("Исходные настройки MuMu восстановлены и проверены.".into())
}
#[cfg(test)]
fn optimize(m: &impl Manager, p: Profile, b: &Store) -> Res<String> {
    apply_profile(m, p, b, read(m)?)
}
fn managed_display(v: &Values) -> bool {
    v.get(MODE).is_some_and(|s| s == "custom")
        && [
            ("960", "540", "180"),
            ("1280", "720", "240"),
            ("1152", "648", "216"),
        ]
        .iter()
        .any(|&(w, h, d)| {
            [(W, w), (H, h), (DPI, d)]
                .iter()
                .all(|&(key, n)| v.get(key).is_some_and(|a| same(a, n)))
        })
}
fn apply_profile(m: &impl Manager, p: Profile, b: &Store, old: Values) -> Res<String> {
    if p.mode == Mode::Custom {
        return Ok("Свой профиль · оставлены текущие настройки MuMu".into());
    }
    let prior = if p.graphics != Graphics::Keep && b.file.exists() {
        snapshot(&b.file, &b.identity)?
    } else {
        Values::new()
    };
    let selected = p.graphics.select(m, old.get(RENDER), prior.get(RENDER))?;
    // Don't claim ownership of a user's renderer until they request a change.
    let mut backup = old.clone();
    if selected.is_none() {
        backup.remove(RENDER);
    }
    let saved = b.preserve(&backup)?;
    let mut goal = Values::new();
    let mut active = vec![format!("{} FPS", p.fps)];
    goal.insert(FPS.to_string(), p.fps.to_string());
    if let Some(choice) = selected {
        if !saved.contains_key(RENDER) {
            return Err("Нет резервной копии графики.".into());
        }
        active.push(format!("графика {choice}"));
        goal.insert(RENDER.into(), choice);
    }
    let adjustable = |keys: &[&str]| {
        keys.iter()
            .all(|k| old.contains_key(*k) && saved.contains_key(*k))
    };
    // Only undo a known launcher preset. A stale original.json must not
    // replace a display the user changed in MuMu since the last session.
    let display = if managed_display(&old) { &saved } else { &old };
    let mut groups = vec![
        (
            vec![
                (CPU, p.cores.to_string()),
                (RAM, p.gb.to_string()),
                (PERF, "custom".into()),
            ],
            format!("{} ядра, {} ГБ", p.cores, p.gb),
        ),
        match p.resolution {
            Some((w, h, dpi)) => (
                vec![
                    (W, w.to_string()),
                    (H, h.to_string()),
                    (DPI, dpi.to_string()),
                    (MODE, "custom".into()),
                ],
                format!("{w}×{h}"),
            ),
            None => (
                [W, H, DPI, MODE]
                    .into_iter()
                    .map(|k| (k, display.get(k).cloned().unwrap_or_default()))
                    .collect(),
                "исходное разрешение".into(),
            ),
        },
    ];
    if p.mode == Mode::Quality {
        // Leave the selected resource budget and display entirely to MuMu.
        groups.clear();
        active.push("качество и ресурсы MuMu".into());
    }
    for (key, setting, name) in [
        (DYNAMIC, p.on_ac.then_some(false), "Дин. FPS"),
        (SYNC, p.vsync, "VSync"),
    ] {
        if let Some(value) = saved.get(key).filter(|_| old.contains_key(key)) {
            let desired = match (setting, matches!(value.as_str(), "0" | "1")) {
                (Some(true), true) => "1",
                (Some(true), false) => "true",
                (Some(false), true) => "0",
                (Some(false), false) => "false",
                (None, _) => value.as_str(),
            };
            if !matches(&old, &Values::from([(key.into(), desired.into())])) {
                let state = if matches!(desired, "0" | "false") {
                    "выкл."
                } else {
                    "вкл."
                };
                groups.push((vec![(key, desired.to_owned())], format!("{name} {state}")));
            }
        }
    }
    // MuMu supports repeated -k and -val. Normal launches need one write and
    // one readback, not a series of processes for each individual setting.
    let mut all = goal.clone();
    let mut descriptions = active.clone();
    for (group, description) in &groups {
        if adjustable(&group.iter().map(|(k, _)| *k).collect::<Vec<_>>()) {
            all.extend(group.iter().map(|(k, v)| (k.to_string(), v.clone())));
            descriptions.push(description.clone());
        }
    }
    if update(m, &old, &all)? {
        return Ok(descriptions.join(" · "));
    }
    // update() verified rollback. Some releases only support a subset.
    if all.len() == goal.len() || !update(m, &read(m)?, &goal)? {
        return Err(if goal.contains_key(RENDER) {
            "MuMu отклонил графику или FPS. Возвращены прежние значения. Выберите «Как в MuMu»."
        } else {
            "Этот MuMu не поддержал лимит кадров. Прежний лимит сохранён."
        }
        .into());
    }
    let mut before = goal;
    for (group, description) in groups {
        if !adjustable(&group.iter().map(|(k, _)| *k).collect::<Vec<_>>()) {
            continue;
        }
        let mut next = before.clone();
        next.extend(group.into_iter().map(|(k, v)| (k.to_string(), v)));
        let current = read(m)?;
        if !next.keys().all(|k| current.contains_key(k)) {
            continue;
        }
        if update(m, &current, &next)? {
            active.push(description);
            before = next;
        }
    }
    if !matches(&read(m)?, &before) {
        return Err("Не все настройки сохранились. Копия доступна для возврата.".into());
    }
    Ok(active.join(" · "))
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Game,
    Focus,
    Market,
    Restore,
    Plain,
}
#[derive(Debug)]
pub struct Outcome {
    pub message: String,
    pub game_ready: bool,
    pub suggested: Option<String>,
}
impl Outcome {
    fn note(message: String) -> Self {
        Self {
            message,
            game_ready: false,
            suggested: None,
        }
    }
}
fn app(m: &impl Manager, pkg: &str, cmd: &str) -> Res<Value> {
    m.call(&["control", "-v", m.instance().id(), "app", cmd, "-pkg", pkg])
}
pub fn vm_pid(v: &Value, instance: Instance) -> Option<u32> {
    if field(v, "index").is_some_and(|n| n != instance.id())
        || flag(v, "is_process_started") != Some(true)
    {
        return None;
    }
    ["headless_pid", "vm_pid", "vmm_pid"]
        .iter()
        .find_map(|k| field(v, k)?.parse::<u32>().ok().filter(|pid| *pid > 0))
}
fn game_file(instance: Instance) -> String {
    format!("game-{}.txt", instance.id())
}
pub fn valid_package(id: &str) -> bool {
    id.len() <= 128
        && id.contains('.')
        && id != PLAY
        && ![
            "android.",
            "com.android.",
            "com.google.android.",
            "com.mumu.",
            "com.netease.mumu.",
        ]
        .iter()
        .any(|k| id.starts_with(k))
        && id.split('.').all(|part| {
            part.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
}
pub fn activity_package(text: &str) -> Option<&str> {
    for key in ["topResumedActivity", "mResumedActivity", "mCurrentFocus"] {
        for line in text.lines().map(str::trim).filter(|l| l.starts_with(key)) {
            for token in line.split_ascii_whitespace() {
                if let Some((id, _)) = token.split_once('/') {
                    return valid_package(id).then_some(id);
                }
            }
        }
    }
    None
}
pub fn active_id(list: &Value) -> Option<&str> {
    let active = list.get("active")?;
    let id = active
        .as_str()
        .or_else(|| active.get("package")?.as_str())
        .or_else(|| active.get("package_name")?.as_str())
        .or_else(|| active.get("packageName")?.as_str())?
        .split('/')
        .next()?;
    valid_package(id).then_some(id)
}
pub fn active_game(list: &Value) -> Option<&str> {
    let id = active_id(list)?;
    if id == BLACK {
        return Some(BLACK);
    }
    named_game(list.get(id)?).then_some(id)
}
fn named_game(metadata: &Value) -> bool {
    ["app_name", "name", "appName", "label"].iter().any(|key| {
        metadata.get(key).and_then(Value::as_str).is_some_and(|s| {
            let s = s.trim();
            s.eq_ignore_ascii_case("BLACK RUSSIA") || s.eq_ignore_ascii_case("BLACKRUSSIA")
        })
    })
}
// A display name is not proof of identity. Only offer the package for confirmation.
pub fn suggested_game(list: &Value) -> Option<String> {
    let mut ids = list
        .as_object()?
        .iter()
        .filter(|(k, v)| valid_package(k) && named_game(v))
        .map(|(k, _)| k);
    let id = ids.next()?;
    (ids.next().is_none() && id != BLACK).then(|| id.clone())
}
pub fn bind_candidate(m: &impl Manager) -> Res<String> {
    let list = m
        .call(&["control", "-v", m.instance().id(), "app", "info", "-i"])
        .unwrap_or(Value::Null);
    active_game(&list)
        .map(str::to_owned)
        .or_else(|| m.foreground().filter(|s| valid_package(s)))
        .or_else(|| active_id(&list).map(str::to_owned))
        .or_else(|| suggested_game(&list))
        .ok_or_else(|| {
            "Откройте саму игру в выбранном MuMu и нажмите «Привязать APK» ещё раз.".into()
        })
}
pub fn save_binding(root: &Path, instance: Instance, id: &str) -> Res<()> {
    if !valid_package(id) {
        return Err("Недопустимый пакет Android.".into());
    }
    fs::create_dir_all(root)
        .and_then(|_| fs::write(root.join(game_file(instance)), id))
        .map_err(|_| "Не удалось сохранить привязку APK.".into())
}
pub fn binding(root: &Path, instance: Instance) -> String {
    fs::read_to_string(root.join(game_file(instance)))
        .ok()
        .filter(|id| valid_package(id))
        .unwrap_or_else(|| BLACK.into())
}
fn app_state(m: &impl Manager, pkg: &str) -> Option<String> {
    let state = app(m, pkg, "info").ok().and_then(|v| field(&v, "state"));
    if state.as_deref() == Some("running") {
        return state;
    }
    let list = m
        .call(&["control", "-v", m.instance().id(), "app", "info", "-i"])
        .unwrap_or(Value::Null);
    if list["active"] == pkg
        || active_id(&list) == Some(pkg)
        || (pkg == BLACK && active_game(&list).is_some())
        || (pkg != PLAY && m.foreground().as_deref() == Some(pkg))
    {
        Some("running".into())
    } else if state.as_deref() == Some("stopped")
        || list.get(pkg).is_some_and(Value::is_object)
        || (valid_package(pkg) && m.installed(pkg))
    {
        Some("stopped".into())
    } else {
        None
    }
}
pub fn game_running(m: &impl Manager) -> bool {
    app_state(m, &m.game()).as_deref() == Some("running")
}
#[derive(Copy, Clone, Default, PartialEq, Debug)]
pub struct Session {
    pub vm: Option<u32>,
    pub player: Option<(u32, usize)>,
}
pub fn session_ids(v: &Value, instance: Instance) -> Session {
    if flag(v, "is_process_started") != Some(true)
        || field(v, "index").is_some_and(|x| x != instance.id())
    {
        return Session::default();
    }
    let vm = vm_pid(v, instance);
    // MuMuManager returns a decimal shell PID and hexadecimal HWND.
    let player = (|| {
        let pid = field(v, "pid")?.parse::<u32>().ok()?;
        let raw = field(v, "main_wnd")?;
        let hwnd = usize::from_str_radix(raw.trim_start_matches("0x"), 16).ok()?;
        (hwnd > 0 && pid > 0 && Some(pid) != vm).then_some((pid, hwnd))
    })();
    Session { vm, player }
}
pub fn game_session(m: &impl Manager) -> Res<Option<u32>> {
    session(m).map(|s| s.vm)
}
pub fn session(m: &impl Manager) -> Res<Session> {
    if !game_running(m) {
        return Err("MuMu не подтвердил запуск Black Russia.".into());
    }
    // Power mode only needs a confirmed running game. Never modify a Windows
    // process without its separate PID, identity, path and signature checks.
    let Ok(v) = info(m) else {
        return Ok(Session::default());
    };
    if flag(&v, "is_process_started") != Some(true) || flag(&v, "is_android_started") == Some(false)
    {
        return Err("Android ещё не запущен.".into());
    }
    Ok(session_ids(&v, m.instance()))
}
pub fn run(
    m: &impl Manager,
    root: &Path,
    path: &str,
    p: Profile,
    action: Action,
    progress: impl Fn(&str),
) -> Res<Outcome> {
    progress(&format!("Проверяю MuMu № {}…", m.instance().id()));
    let v = info(m)?;
    let store = Store {
        file: root.join(m.instance().backup()),
        identity: format!(
            "{}|{}|{}",
            path.to_lowercase(),
            m.instance().id(),
            field(&v, "created_timestamp").unwrap_or_default()
        ),
    };
    if action == Action::Restore {
        let message = restore(m, &store)?;
        pace::clear(root, m.instance());
        return Ok(Outcome::note(message));
    }
    let running = flag(&v, "is_process_started") == Some(true);
    let optimize_launch = matches!(action, Action::Game | Action::Focus) && !running;
    if running && matches!(action, Action::Game | Action::Focus) && p.graphics != Graphics::Keep {
        return Err(
            "Для смены графики закройте MuMu. Для игры без смены выберите «Как в MuMu».".into(),
        );
    }
    let mut summary = if optimize_launch {
        progress("Сохраняю профиль, применяю и проверяю параметры…");
        let mut selected = p;
        let current = read(m)?;
        let learned = action == Action::Focus
            && p.mode == Mode::Auto
            && pace::prefer_unsynced(root, path, m, p, &store, &current);
        if learned {
            selected.vsync = Some(false);
        }
        let mut s = apply_profile(m, selected, &store, current)?;
        if learned
            && read(m).is_ok_and(|v| matches!(v.get(SYNC).map(String::as_str), Some("0" | "false")))
        {
            s.insert_str(0, "По замерам без VSync · ");
        }
        progress(&format!("Проверено · {s}"));
        s
    } else if running && action == Action::Game {
        "MuMu уже работал. Для автонастройки закройте его перед запуском.".into()
    } else {
        "Настройки не менялись.".into()
    };
    let game = m.game();
    let pkg = if action == Action::Market {
        PLAY
    } else if valid_package(&game) {
        game.as_str()
    } else {
        return Err("Проверьте привязку APK.".into());
    };
    let label = if pkg == PLAY {
        "Google Play"
    } else {
        "Black Russia"
    };
    if !running {
        progress("Запускаю MuMu. Ожидаю готовности Android…");
        m.call(&["control", "-v", m.instance().id(), "launch"])?;
    }
    let start = Instant::now();
    if !running || flag(&v, "is_android_started") != Some(true) {
        loop {
            if start.elapsed() > Duration::from_secs(125) {
                return Err(
                    "Android ещё не готов. Дождитесь рабочего стола MuMu и повторите.".into(),
                );
            }
            sleep(Duration::from_millis(
                if start.elapsed() < Duration::from_secs(2) {
                    650
                } else {
                    1800
                },
            ));
            if let Ok(status) = info(m) {
                if field(&status, "launch_err_code").is_some_and(|s| s != "0") {
                    return Err("MuMu сообщил об ошибке запуска. Проверьте его окно.".into());
                }
                if flag(&status, "is_android_started") == Some(true) {
                    if optimize_launch && action == Action::Game && p.mode != Mode::Eco {
                        if let Some(pid) =
                            field(&status, "headless_pid").and_then(|v| v.parse::<u32>().ok())
                        {
                            if m.optimize_new_vm(pid) {
                                summary.push_str(" · EcoQoS снят");
                            }
                        }
                    }
                    break;
                }
            }
        }
    }
    progress(&format!("Android готов. Открываю {label}…"));
    let mut state = app_state(m, pkg);
    if state.is_none() {
        progress("Жду список установленных приложений Android…");
        for _ in 0..2 {
            sleep(Duration::from_millis(900));
            state = app_state(m, pkg);
            if state.is_some() {
                break;
            }
        }
    }
    if state.is_none() {
        if pkg == BLACK && matches!(action, Action::Game | Action::Focus) {
            if let Some(id) = m
                .call(&["control", "-v", m.instance().id(), "app", "info", "-i"])
                .ok()
                .as_ref()
                .and_then(suggested_game)
            {
                return Ok(Outcome {
                    message: "Найден другой пакет игры.".into(),
                    game_ready: false,
                    suggested: Some(id),
                });
            }
        }
        return Ok(Outcome::note(format!(
            "MuMu № {} не нашёл {label}. Для игры откройте её в MuMu и нажмите «Привязать APK».",
            m.instance().id()
        )));
    }
    // Never relaunch the activity just to change the VM's Windows priority.
    if pkg != PLAY && state.as_deref() == Some("running") {
        return Ok(Outcome {
            message: "Игра уже запущена. Для смены лимита сначала закройте MuMu.".into(),
            game_ready: true,
            suggested: None,
        });
    }
    app(m, pkg, "launch")?;
    for delay in [350, 750, 1100, 1100, 1100, 1100, 1100] {
        sleep(Duration::from_millis(delay));
        if app_state(m, pkg).as_deref() == Some("running") {
            return Ok(Outcome {
                message: format!("{label} · {summary}"),
                game_ready: pkg != PLAY,
                suggested: None,
            });
        }
    }
    Ok(Outcome::note(format!(
        "Запуск {label} не подтверждён. Проверьте окно MuMu. {summary}"
    )))
}
#[cfg(test)]
mod tests;
