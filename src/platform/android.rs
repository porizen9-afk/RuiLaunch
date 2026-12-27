//! Read-only layer discovery. Do not start a system ADB server, reset
//! statistics, change Android settings or pass untrusted shell arguments.
use super::*;
use crate::frames::{Chart, Frames};

impl Exe {
    pub(super) fn android(&self, style: usize, query: &str) -> Option<String> {
        let prefixed = format!("shell {query}");
        let (verb, cmd) = match style {
            0 => ("sh", query),
            1 => ("adb", prefixed.as_str()),
            _ => ("adb", query),
        };
        let bytes = self.raw(&[verb, "-v", self.1.id(), "-c", cmd], 2).ok()?;
        let text = crate::frames::text(&bytes, self.1.id());
        (!text.trim().is_empty()).then_some(text)
    }
}
pub(super) fn sample_game(
    manager: Option<PathBuf>,
    instance: Instance,
    tx: std::sync::mpsc::Sender<Chart>,
) -> Frames {
    let mut frames = Frames::default();
    frames.reason = "MuMu не найден";
    let Some(path) = manager else { return frames };
    if !named(&path) || !is_netease(&path) {
        frames.reason = "Подпись MuMu не подтверждена";
        return frames;
    }
    let exe = Exe(path, instance);
    let start = Instant::now();
    thread::sleep(Duration::from_secs(2));
    let bound = exe.game();
    let apps = exe
        .raw(&["control", "-v", instance.id(), "app", "info", "-i"], 2)
        .ok()
        .and_then(|b| parse(&b, instance).ok());
    let package = if bound == crate::core::BLACK {
        apps.as_ref()
            .and_then(crate::core::active_game)
            .unwrap_or(&bound)
    } else {
        &bound
    };
    if !crate::core::valid_package(package) {
        frames.reason = "Проверьте привязку APK";
        return frames;
    }
    let mut source: Option<(usize, String)> = None;
    let mut searches = 0;
    let mut idle = 0;
    let mut route = 0;
    frames.reason = "MuMu не вернул данные ADB или sh";
    while start.elapsed().as_secs() < 30 {
        if source.is_none() {
            if searches >= 3 {
                break;
            }
            let mut candidates = Vec::new();
            for attempt in 0..3 {
                if start.elapsed().as_secs() >= 30 {
                    break;
                }
                let style = (route + attempt) % 3;
                let Some(list) = exe.android(style, "dumpsys SurfaceFlinger --list") else {
                    continue;
                };
                let lower = list.to_ascii_lowercase();
                if [
                    "permission denied",
                    "permission denial",
                    "unauthorized",
                    "not allowed",
                    "adb disabled",
                ]
                .iter()
                .any(|e| lower.contains(e))
                {
                    frames.reason = "Android запретил чтение SurfaceFlinger";
                    return frames;
                }
                if lower.contains("device offline") {
                    frames.reason = "ADB сообщает device offline";
                    continue;
                }
                let names = crate::frames::layers(&list, package);
                if names.is_empty() {
                    frames.reason = if list.contains(package) {
                        "Виден APK, нет SurfaceView игры"
                    } else {
                        "Нет слоя привязанного APK в Android"
                    };
                    continue;
                }
                for name in names {
                    if start.elapsed().as_secs() >= 30 {
                        break;
                    }
                    let cmd = format!("dumpsys SurfaceFlinger --latency '{name}'");
                    let Some(raw) = exe.android(style, &cmd) else {
                        continue;
                    };
                    let mut probe = Frames::default();
                    probe.record(0, &raw);
                    if probe.has_data() {
                        candidates.push((cmd, probe))
                    }
                }
                if !candidates.is_empty() {
                    route = style;
                    break;
                }
                frames.reason = "SurfaceFlinger не вернул метки показа";
            }
            // An obsolete BLAST layer may still have old timestamps. Select
            // it only when its clock advances between two observations.
            thread::sleep(Duration::from_millis(if candidates.is_empty() {
                1200
            } else {
                600
            }));
            for (cmd, mut probe) in candidates {
                if start.elapsed().as_secs() >= 30 {
                    break;
                }
                if let Some(raw) = exe.android(route, &cmd) {
                    let sec = start.elapsed().as_secs() as u32;
                    probe.record(sec, &raw);
                    if probe.len() > 0 {
                        frames.resume(probe);
                        source = Some((route, cmd));
                        frames.reason = "Меньше 20 новых интервалов";
                        idle = 0;
                        break;
                    }
                    frames.reason = "Метки SurfaceFlinger не обновляются";
                }
            }
            searches += 1;
            continue;
        }
        let (style, cmd) = source.as_ref().unwrap();
        thread::sleep(Duration::from_millis(850));
        let before = frames.len();
        if let Some(raw) = exe.android(*style, cmd) {
            frames.record(start.elapsed().as_secs() as u32, &raw);
        } else {
            frames.reason = "Пропал ответ Android"
        }
        let mut chart = frames.chart();
        if frames.len() == before {
            idle += 1;
            chart.recent = None;
            if idle >= 2 {
                frames.reset_layer();
                source = None;
                frames.reason = "Потерян слой или игра на паузе";
            }
        } else {
            idle = 0
        }
        if tx.send(chart).is_err() {
            break;
        }
    }
    frames
}
