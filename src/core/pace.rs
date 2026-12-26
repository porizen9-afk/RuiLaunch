// Compare like-for-like manual runs. The only possible change is VSync
// in the 60 Hz AC Auto profile. No inferred frames from CPU or GPU use.
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

const WEEK: u64 = 7 * 24 * 3600;
fn now() -> Option<u64> {
    Some(SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs())
}
fn file(root: &Path, instance: Instance) -> PathBuf {
    root.join(format!("pace-{}.json", instance.id()))
}
pub(super) fn clear(root: &Path, instance: Instance) {
    let _ = fs::remove_file(file(root, instance));
}

#[derive(Clone, Debug)]
pub struct Trial {
    instance: Instance,
    key: Value,
    sync: bool,
}
impl Trial {
    pub fn from_settings(
        v: &Value,
        path: &Path,
        instance: Instance,
        game: &str,
        hz: u32,
    ) -> Option<Self> {
        let (cap, dynamic, sync) = frame_limits(v);
        if !matches!(hz, 59 | 60)
            || cap != Some(60)
            || dynamic != Some(false)
            || !valid_package(game)
        {
            return None;
        }
        let mut signature = json!({"manager":path.to_str()?.to_lowercase(),"game":game,"hz":hz,"graphics":renderer(v)?});
        for k in [CPU, RAM, PERF, MODE, W, H, DPI] {
            let value = field(v, k).filter(|s| sane(k, s))?;
            signature[k] = if matches!(k, PERF | MODE) {
                json!(value)
            } else {
                json!(value.parse::<f64>().ok()?)
            };
        }
        Some(Self {
            instance,
            key: signature,
            sync: sync?,
        })
    }
    fn load(&self, root: &Path) -> Option<Value> {
        let f = file(root, self.instance);
        if fs::metadata(&f).ok()?.len() > 16384 {
            return None;
        }
        let v: Value = serde_json::from_slice(&fs::read(f).ok()?).ok()?;
        (v.get("key") == Some(&self.key)).then_some(v)
    }
    pub fn save(&self, root: &Path, frames: &crate::frames::Frames) -> Option<&'static str> {
        let score = frames.pacing()?;
        let mut v = self.load(root).unwrap_or_else(|| json!({"key":self.key}));
        let t = now()?;
        v[if self.sync { "on" } else { "off" }] =
            json!({"time":t,"fps":score.0,"p95":score.1,"slow":score.2});
        fs::write(file(root, self.instance), v.to_string()).ok()?;
        Some(match choose(&v, t) {
            Some(false) => "Авто выберет 60 FPS без VSync при следующем запуске с фокусом.",
            Some(true) => "Авто оставит VSync. Заметного преимущества без него нет.",
            None if self.sync => "Для сравнения повторите маршрут в режиме «Без VSync».",
            None => "Для сравнения повторите маршрут в режиме «Авто».",
        })
    }
}
fn choose(v: &Value, t: u64) -> Option<bool> {
    let sample = |k: &str| {
        let row = v.get(k)?;
        let age = t.checked_sub(row["time"].as_u64()?)?;
        let fps = row["fps"].as_f64()?;
        let p95 = row["p95"].as_f64()?;
        let slow = row["slow"].as_f64()?;
        (age <= WEEK
            && (15.0..=66.).contains(&fps)
            && (5.0..=200.).contains(&p95)
            && (0.0..=1.0).contains(&slow))
        .then_some((fps, p95, slow))
    };
    let (a, p, s) = sample("on")?;
    let (b, q, r) = sample("off")?;
    // Require a material reduction in long frames with no material
    // regression in the other two metrics. Keep sync for near ties.
    let smoother = (r + 0.02 <= s && q <= p + 1.) || (q + 3. <= p && r <= s + 0.005);
    Some(!(smoother && b + 1. >= a))
}
pub(super) fn prefer_unsynced(
    root: &Path,
    path: &str,
    m: &impl Manager,
    p: Profile,
    store: &Store,
    current: &Values,
) -> bool {
    let check = || -> Option<bool> {
        if p.vsync != Some(true)
            || p.graphics != Graphics::Keep
            || !file(root, m.instance()).is_file()
        {
            return None;
        }
        let mut v = snapshot(&store.file, &store.identity).ok()?;
        // Build the expected profile with the user's original resolution and
        // actual current backend. Bail out on any ambiguous or missing field.
        for key in [RENDER, CPU, RAM, PERF, SYNC, DYNAMIC, W, H, DPI, MODE] {
            current.get(key)?;
            if key != RENDER {
                v.get(key)?;
            }
        }
        if !managed_display(current) {
            for k in [MODE, W, H, DPI] {
                v.insert(k.into(), current.get(k)?.clone());
            }
        }
        v.insert(RENDER.into(), current.get(RENDER)?.clone());
        for (k, s) in [
            (FPS, "60".to_string()),
            (DYNAMIC, "false".into()),
            (CPU, p.cores.to_string()),
            (RAM, p.gb.to_string()),
            (PERF, "custom".into()),
        ] {
            v.insert(k.into(), s);
        }
        let trial =
            Trial::from_settings(&json!(v), Path::new(path), m.instance(), &m.game(), p.hz)?;
        choose(&trial.load(root)?, now()?)
    };
    check() == Some(false)
}

#[test]
fn rejects_stale_malformed_or_ambiguous_pairs() {
    let t = WEEK + 5;
    let mut v = json!({"on":{"time":t,"fps":54,"p95":33.3,"slow":0.14}});
    assert_eq!(choose(&v, t), None);
    v["off"] = json!({"time":t,"fps":55,"p95":33.3,"slow":0.13});
    assert_eq!(choose(&v, t), Some(true));
    v["off"]["slow"] = json!(0.08);
    assert_eq!(choose(&v, t), Some(false));
    v["off"]["fps"] = json!(45);
    assert_eq!(choose(&v, t), Some(true));
    v["off"]["time"] = json!(1);
    assert_eq!(choose(&v, t), None);
    v["off"]["time"] = json!(t + 1);
    assert_eq!(choose(&v, t), None);
    v["off"]["time"] = json!(t);
    v["off"]["p95"] = json!(-1);
    assert_eq!(choose(&v, t), None);
}
