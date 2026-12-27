//! Two supervised passes. Only Windows AC mode changes. The user owns
//! movement and login. Missing Android samples never become a score.
use super::*;
use crate::{
    frames::{Chart, Frames},
    power::{self, win::Windows, Modes},
};
use serde_json::json;
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn path(dir: &Path, id: Instance) -> PathBuf {
    dir.join(format!("power-test-{}.json", id.id()))
}

fn signature(m: &Exe) -> Res<Value> {
    let settings = crate::core::profile_key(m)?;
    let ac = Windows.read().ok_or("Windows не сообщает режим питания.")?;
    Ok(
        json!({"path":m.0,"instance":m.1.id(),"package":m.game(),"settings":settings,"mode":format!("{ac:032x}"),"hz":system(Mode::Auto).hz}),
    )
}
pub(super) fn use_best(m: &Exe, dir: &Path) -> bool {
    let read = || -> Option<bool> {
        let file = path(dir, m.1);
        if fs::metadata(&file).ok()?.len() > 16384 {
            return None;
        }
        let v: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
        if now().checked_sub(v["at"].as_u64()?)? > 604800 || signature(m).ok()? != v["key"] {
            return None;
        }
        v["use_best"].as_bool()
    };
    read().unwrap_or(true)
}

type Score = (f64, f64, f64);
fn winner((fps, p95, slow): Score, (next, p, q): Score) -> bool {
    next + 0.5 >= fps
        && p <= p95 + 0.5
        && q <= slow + 0.005
        && (q + 0.02 <= slow || p + 2. <= p95 || next >= fps + 2.)
}

fn score(f: &Frames) -> Option<Score> {
    let c = f.chart();
    if f.len() as f64 / c.mean? < 19.0 {
        return None;
    }
    f.pacing()
}

pub fn compare(
    path_m: PathBuf,
    instance: Instance,
    progress: impl Fn(&str),
    plot: impl Fn(Chart),
) -> Res<String> {
    let m = Exe::open(path_m, instance)?;
    let dir = root()?;
    if power::win::status() != (Some(true), Some(false)) {
        return Err("Для A/B нужна сеть и исходный режим Windows ниже максимального. Используйте обычный замер.".into());
    }
    let ids = crate::core::session(&m)?;
    let key = signature(&m)?;
    if key["settings"]["max_frame_rate"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        != Some(60.)
    {
        return Err(
            "Автотест рассчитан на текущий лимит 60 FPS. Параметры MuMu не изменены.".into(),
        );
    }
    let pass = |name: &str, expected: bool| -> Res<Score> {
        let mut measured = None;
        let stable = std::cell::Cell::new(true);
        probe(
            Some(m.0.clone()),
            instance,
            false,
            60,
            |s| {
                if power::win::status() != (Some(true), Some(expected)) {
                    stable.set(false)
                }
                progress(&format!("{name} · {s}"));
            },
            &plot,
            |f| measured = score(f),
        )?;
        if !stable.get() || crate::core::session(&m)? != ids {
            return Err("Изменились питание или сеанс игры. Результат A/B отброшен.".into());
        }
        let result = measured.ok_or(
            "Мало непрерывных кадров Android. Подробности в result.txt. Выбор профиля отменён.",
        )?;
        for file in ["load.csv", "frames.csv", "result.txt"] {
            fs::copy(dir.join(file), dir.join(format!("ab-{name}-{file}")))
                .map_err(|_| "Не удалось сохранить серию A/B.")?;
        }
        Ok(result)
    };
    let a = pass("A", false)?;
    if signature(&m)? != key {
        return Err("Профиль изменён во время теста A.".into());
    }
    let mut lease = power::Boost::start(Windows, dir.join("power-ac.txt"));
    if !lease.owns_mode() || power::win::status() != (Some(true), Some(true)) {
        return Err("Windows не подтвердила временное ускорение. Тест B отменён.".into());
    }
    let result = pass("B", true);
    if !lease.restore() {
        return Err("Проверьте питание Windows. Копия сохранена для восстановления.".into());
    }
    let b = result?;
    if signature(&m)? != key {
        return Err("Профиль изменился. Результаты не применены.".into());
    }
    let best = winner(a, b);
    let value = json!({"at":now(),"key":key,"use_best":best,"columns":["fps","p95_ms","long_fraction"],"A":a,"B":b});
    fs::write(path(&dir, instance), value.to_string())
        .map_err(|_| "Нет доступа к файлу автотеста.")?;
    let choice = if best {
        "макс. питание"
    } else {
        "исходное питание"
    };
    Ok(format!("A → B    {:.1} → {:.1} FPS   ·   P95 {:.1} → {:.1} мс\nАвто · {choice}. Режим Windows восстановлен.",a.0,b.0,a.1,b.1))
}

#[test]
fn prioritise_consistency_and_keep_baseline_on_ties() {
    let a = (49., 35., 0.17);
    assert!(!winner(a, a));
    assert!(!winner(a, (52., 43., 0.21)));
    assert!(!winner(a, (44., 29., 0.10)));
    assert!(winner(a, (50., 30., 0.10)));
}
