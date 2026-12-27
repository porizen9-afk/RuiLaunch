//! Optional Android presentation timing for the game surface in the selected MuMu instance.
//! All queries are read-only. No reset of SurfaceFlinger statistics.
#[cfg(test)]
use crate::core::BLACK;
use serde_json::Value;

pub fn text(bytes: &[u8], index: &str) -> String {
    let source = if bytes.starts_with(&[255, 254]) {
        String::from_utf16_lossy(
            &bytes[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect::<Vec<_>>(),
        )
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    let raw = source.trim().trim_start_matches('\u{feff}');
    let parsed = serde_json::from_str::<Value>(raw).ok().or_else(|| {
        // Some manager versions print a banner before their JSON response.
        let start = raw.find('{')?;
        serde_json::from_str(&raw[start..]).ok()
    });
    let Some(data) = parsed else { return source };
    let mut node = &data;
    for _ in 0..8 {
        if let Some(s) = node.as_str() {
            return s.into();
        }
        if let Some(rows) = node.as_array() {
            if rows.len() == 1 {
                node = &rows[0];
                continue;
            }
            if rows.iter().all(Value::is_string) {
                return rows
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            return String::new();
        }
        if ["error_code", "errcode", "err_code"]
            .iter()
            .any(|k| node.get(k).is_some_and(|c| c != 0 && c != "0"))
        {
            return String::new();
        }
        match [
            index,
            "data",
            "stdout",
            "output",
            "result",
            "out",
            "response",
            "content",
            "cmd_output",
        ]
        .iter()
        .find_map(|k| node.get(*k))
        {
            Some(v) => node = v,
            None => return String::new(),
        }
    }
    String::new()
}

// Do not feed arbitrary display labels into a shell. Only accept simple,
// fully qualified Android SurfaceView names for the game's own package.
pub fn layers<'a>(lines: &'a str, package: &str) -> Vec<&'a str> {
    let mut found: Vec<_> = lines
        .lines()
        .map(str::trim)
        .filter_map(|s| {
            let at = s.find("SurfaceView")?;
            let (prefix, name) = s.split_at(at);
            prefix
                .bytes()
                .all(|c| c.is_ascii_digit() || b"# :[]".contains(&c))
                .then_some(name)
        })
        .filter(|s| {
            if s.len() > 220
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b" ._#[]()/-:".contains(&b))
            {
                return false;
            }
            let Some(rest) = s.strip_prefix("SurfaceView") else {
                return false;
            };
            let Some(rest) = rest
                .trim_start_matches([' ', '[', '-', ':', '('])
                .strip_prefix(package)
            else {
                return false;
            };
            rest.starts_with('/') || rest.starts_with(']') || rest.starts_with(')')
        })
        .filter(|s| !s.contains("Background"))
        .take(32)
        .collect();
    found.sort_by_key(|s| {
        std::cmp::Reverse((
            s.contains("(BLAST)"),
            s.rsplit_once('#')
                .and_then(|(_, n)| n.parse::<u64>().ok())
                .unwrap_or_default(),
        ))
    });
    found.dedup();
    found.truncate(4);
    found
}

#[cfg(test)]
fn layer<'a>(lines: &'a str, package: &str) -> Option<&'a str> {
    layers(lines, package).first().copied()
}

#[derive(Default)]
pub struct Frames {
    #[cfg(windows)]
    pub reason: &'static str,
    last: Option<u64>,
    pub interrupted: bool,
    intervals: Vec<(u32, u64)>,
}

#[derive(Clone, Default)]
pub struct Chart {
    pub bars: Vec<f64>,
    pub recent: Option<f64>,
    pub mean: Option<f64>,
    pub peak: f64,
    pub stalls: usize,
    pub low: Option<f64>,
    pub tail: Option<f64>,
}
impl Chart {
    pub fn lows(&self) -> String {
        let show = |v: Option<f64>| v.map(|n| format!("{n:.1}")).unwrap_or_else(|| "н/д".into());
        format!(
            "1% Low {}   ·   0.1% Low {}",
            show(self.low),
            show(self.tail)
        )
    }
}
impl Frames {
    pub fn len(&self) -> usize {
        self.intervals.len()
    }
    pub fn has_data(&self) -> bool {
        self.last.is_some()
    }
    pub fn resume(&mut self, mut fresh: Self) {
        self.last = fresh.last;
        self.intervals.append(&mut fresh.intervals);
    }
    pub fn reset_layer(&mut self) {
        if self.len() > 0 {
            self.interrupted = true;
        }
        self.last = None;
    }
    pub fn chart(&self) -> Chart {
        let mut out = Chart::default();
        let Some((mean, _, _)) = self.summary() else {
            return out;
        };
        out.mean = Some(mean);
        let mut ns: Vec<_> = self.intervals.iter().map(|&(_, dt)| dt).collect();
        let mut sum = 0u64;
        let mut count = 0;
        for &(sec, dt) in self.intervals.iter().rev() {
            if Some(sec) != self.intervals.last().map(|v| v.0) || sum >= 1_000_000_000 {
                break;
            }
            sum = sum.saturating_add(dt);
            count += 1;
        }
        if count >= 5 && sum >= 250_000_000 {
            out.recent = Some(count as f64 * 1e9 / sum as f64);
        }
        out.bars = ns
            .chunks(ns.len().div_ceil(96))
            .map(|chunk| *chunk.iter().max().unwrap() as f64 / 1e6)
            .collect();
        out.stalls = ns.iter().filter(|&&v| v >= 50_000_000).count();
        ns.sort_unstable_by(|a, b| b.cmp(a));
        out.peak = ns[0] as f64 / 1e6;
        let low = |divider| {
            if ns.len() < divider {
                return None;
            }
            let n = ns.len().div_ceil(divider);
            Some(1e9 * n as f64 / ns[..n].iter().map(|v| *v as f64).sum::<f64>())
        };
        out.low = low(100);
        out.tail = low(1000);
        out
    }
    pub fn record(&mut self, sec: u32, raw: &str) {
        let mut lines = raw.lines().map(str::trim).filter(|s| !s.is_empty());
        // SurfaceFlinger returns refresh period and three timestamps per row.
        let Some(period) = lines.by_ref().take(6).find_map(|v| v.parse::<u64>().ok()) else {
            return;
        };
        if !(1_000_000..=100_000_000).contains(&period) {
            return;
        }
        let mut samples = Vec::new();
        for row in lines.take(512) {
            let mut numbers = row.split_whitespace().map(|n| n.parse::<u64>().ok());
            let (Some(Some(_)), Some(Some(when)), Some(Some(_)), None) = (
                numbers.next(),
                numbers.next(),
                numbers.next(),
                numbers.next(),
            ) else {
                continue;
            };
            if when > 0 && when < i64::MAX as u64 {
                samples.push(when)
            }
        }
        samples.sort_unstable();
        samples.dedup();
        let Some(&high) = samples.last() else { return };
        let prev = self.last;
        self.last = Some(high.max(prev.unwrap_or(0)));
        if sec == 0 || prev.is_none() {
            return;
        }
        // Never bridge windows. MuMu can overwrite the whole ring between
        // samples, so the gap between two dumps is not a long game frame.
        for pair in samples.windows(2) {
            if pair[1] > prev.unwrap_or(0) {
                let dt = pair[1] - pair[0];
                if dt >= 500_000 {
                    self.intervals.push((sec, dt))
                }
            }
        }
    }
    pub fn csv(&self) -> String {
        let mut s = String::from("sample_second,frame_interval_ns\r\n");
        for (t, n) in &self.intervals {
            s.push_str(&format!("{t},{n}\r\n"))
        }
        s
    }
    pub fn pacing(&self) -> Option<(f64, f64, f64)> {
        // Require samples in four separate five-second periods.
        // Skip single bursts, paused activities and interrupted runs.
        if self.interrupted
            || self.intervals.len() < 240
            || self.intervals.iter().any(|&(_, dt)| dt > 1_000_000_000)
            || [1u32, 6, 11, 16, 21]
                .iter()
                .filter(|&&t| {
                    self.intervals
                        .iter()
                        .filter(|&&(s, _)| (t..t + 5).contains(&s))
                        .count()
                        >= 40
                })
                .count()
                < 4
        {
            return None;
        }
        let (fps, p95, slow) = self.summary()?;
        ((15.0..=66.).contains(&fps) && (5.0..=200.).contains(&p95)).then_some((
            fps,
            p95,
            slow as f64 / self.intervals.len() as f64,
        ))
    }
    pub fn detail(&self) -> Option<String> {
        let (_, _, slow) = self.summary()?;
        let mut dt = self.intervals.iter().map(|&(_, v)| v).collect::<Vec<_>>();
        let count = dt.len();
        let tail = if count >= 100 {
            dt.sort_unstable();
            let p99 = dt[(99 * count).div_ceil(100) - 1] as f64 / 1e6;
            format!("P99 {p99:.1} мс · ")
        } else {
            String::new()
        };
        let chart = self.chart();
        let extra = format!(
            "{} · пик {:.2} мс · интервалы от 50 мс {}\r\n",
            chart.lows(),
            chart.peak,
            chart.stalls
        );
        Some(format!("{extra}{tail}интервалы от 25 мс — {slow} из {count}. Это выборки Android, часть кадров между замерами пропущена.\r\n"))
    }
    pub fn summary(&self) -> Option<(f64, f64, usize)> {
        if self.intervals.len() < 20 {
            return None;
        }
        let mut durations = self.intervals.iter().map(|&(_, dt)| dt).collect::<Vec<_>>();
        durations.sort_unstable();
        let avg_fps =
            1e9 * durations.len() as f64 / durations.iter().map(|d| *d as f64).sum::<f64>();
        let percentile = durations[(95 * durations.len()).div_ceil(100) - 1] as f64 / 1e6;
        let slow = durations.iter().filter(|&&d| d >= 25_000_000).count();
        Some((avg_fps, percentile, slow))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn layer(lines: &str) -> Option<&str> {
        super::layer(lines, BLACK)
    }
    #[test]
    fn foreground_apk_layer() {
        let id = "SurfaceView[com.example.client/.Game](BLAST)#381";
        assert_eq!(super::layer(id, "com.example.client"), Some(id));
        assert_eq!(super::layer(id, "com.example"), None);
        let id = "SurfaceView(com.example.client/.Game)#2";
        assert_eq!(super::layer(id, "com.example.client"), Some(id));
    }
    fn text(bytes: &[u8]) -> String {
        super::text(bytes, "0")
    }
    fn dump(start: u64, n: u64, period: u64) -> String {
        let mut s = "16666667\n0 0 0\n0 9223372036854775807 1\n".to_string();
        for i in 0..n {
            s.push_str(&format!("1 {} 2\n", start + i * period))
        }
        s
    }
    #[test]
    fn tail_uses_enough_real_intervals() {
        let mut f = Frames::default();
        assert_eq!(f.detail(), None);
        f.intervals = vec![(5, 16_666_667); 98];
        assert!(!f.detail().unwrap().contains("P99"));
        f.intervals.extend([(5, 36_000_000), (5, 47_000_000)]);
        assert!(f.detail().unwrap().contains("P99 36.0"));
        assert!(f.detail().unwrap().contains("2 из 100"));
    }
    #[test]
    fn no_tuning_from_one_frame_window() {
        let mut frames = Frames {
            intervals: vec![(5, 16_666_667); 250],
            ..Default::default()
        };
        assert_eq!(frames.pacing(), None);
        frames.intervals = (0..250).map(|i| (5 * (i / 50 + 1), 16_666_667)).collect();
        assert!(frames.pacing().is_some());
        frames.intervals.push((25, 2_000_000_000));
        assert_eq!(frames.pacing(), None);
    }
    #[test]
    fn exact_package_only() {
        let id = "SurfaceView[com.launcher.brgame/.Game](BLAST)#127";
        assert_eq!(
            layer(&format!("SurfaceView[com.other/.Game]#1\n{id}")),
            Some(id)
        );
        for bad in [
            "SurfaceView[com.launcher.brgame.evil/.Game]",
            "SurfaceView[com.launcher.brgame/.Game];echo",
            "SurfaceView[com.launcher.brgame/.A]'",
            "com.launcher.brgame",
            "SurfaceView[com.launcher.brgame/.X]$",
        ] {
            assert_eq!(layer(bad), None)
        }
        assert_eq!(text(br#"{"0":{"output":"a\nb"}}"#), "a\nb");
        assert!(text(br#"{"0":{"output":"noise","error_code":2}}"#).is_empty());
    }
    #[test]
    fn adb_wrapped_output() {
        let reply = br#"MuMu
{"data":[{"stdout":["not this one","SurfaceView - com.launcher.brgame/.Game#0"]}]}"#;
        assert_eq!(
            layer(&text(reply)),
            Some("SurfaceView - com.launcher.brgame/.Game#0")
        );
        assert!(text(br#"{"result":"abc","errcode":"1"}"#).is_empty());
    }
    #[test]
    fn rolling_samples() {
        let mut f = Frames::default();
        f.record(0, &dump(100, 50, 16_666_667));
        assert!(f.summary().is_none());
        f.record(10, &format!("connected\n{}", dump(100, 100, 16_666_667)));
        f.record(20, &dump(100, 100, 16_666_667));
        f.record(30, &dump(30_000_000_000, 41, 16_666_667));
        assert_eq!(f.csv().lines().count(), 91);
        let (fps, p95, slow) = f.summary().unwrap();
        assert!((fps - 60.).abs() < 0.001 && (p95 - 16.666667).abs() < 0.001);
        assert_eq!(slow, 0)
    }
    #[test]
    fn no_fabricated_frames() {
        let mut f = Frames::default();
        f.record(0, "no data");
        f.record(10, &dump(100, 40, 25_000_000));
        assert!(f.summary().is_none());
        f.record(20, &dump(100, 80, 25_000_000));
        assert_eq!(f.summary(), Some((40., 25., 40)));
    }
}

#[test]
fn nx_prefers_latest_exact_blast_and_never_chains_commands() {
    let names = "SurfaceView[com.br.top.evil/.Game](BLAST)#9\n#12: SurfaceView[com.br.top/.Game](BLAST)#12\nSurfaceView[com.br.top/.Game](BLAST)#1\nSurfaceView[com.br.top/.Game] | sh";
    let items = layers(names, "com.br.top");
    assert_eq!(items.len(), 2);
    assert!(items[0].ends_with("#12"));
}
#[test]
fn slowest_tail_is_weighted_by_elapsed_time() {
    let mut f = Frames {
        intervals: vec![(1, 16_000_000); 999],
        ..Default::default()
    };
    assert!(f.chart().tail.is_none());
    f.intervals.push((2, 100_000_000));
    let c = f.chart();
    assert_eq!(c.tail, Some(10.));
    assert_eq!(c.stalls, 1);
    assert_eq!(c.peak, 100.);
    assert!((c.low.unwrap() - 1e10 / 244e6).abs() < 0.001);
    assert!(c.bars.contains(&100.));
    f.reset_layer();
    assert!(f.pacing().is_none());
}
