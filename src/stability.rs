// One sample per second. Page Reads includes mapped files, not just pagefile.sys.
#[derive(Default, Clone, Copy)]
pub struct Host {
    pub free: Option<u64>,
    pub mhz: Option<u32>,
    pub reads: Option<u32>,
}
impl Host {
    pub fn fields(self) -> String {
        format!("{},{}", number(self.mhz), number(self.reads))
    }
}
fn number(n: Option<u32>) -> String {
    n.map(|v| v.to_string()).unwrap_or_default()
}
pub fn report(samples: &[Host]) -> String {
    let range = |mut v: Vec<u64>, unit: &str| {
        if v.is_empty() {
            return "нет данных".to_string();
        }
        v.sort_unstable();
        format!("{}–{} {unit}", v[0], v[v.len() - 1])
    };
    let free = range(samples.iter().filter_map(|s| s.free).collect(), "МБ");
    let mhz = range(
        samples
            .iter()
            .filter_map(|s| s.mhz.map(u64::from))
            .collect(),
        "МГц",
    );
    let reads = range(
        samples
            .iter()
            .filter_map(|s| s.reads.map(u64::from))
            .collect(),
        "операций/с",
    );
    let paired = samples
        .iter()
        .filter(|s| s.free.is_some() && s.reads.is_some())
        .count();
    let hits = samples
        .iter()
        .filter(|s| matches!((s.free, s.reads), (Some(0..=767), Some(50..))))
        .count();
    let note = if paired < 20 || paired * 4 < samples.len() * 3 {
        "Недостаточно данных для оценки нагрузки на память."
    } else if hits * 3 >= paired {
        "Часто мало свободной памяти одновременно с чтением страниц. Сравните с запуском без браузера и других тяжёлых программ."
    } else {
        "Длительного совпадения низкого запаса памяти и частых чтений страниц не видно."
    };
    format!("Доступно Windows — {free}\r\nЧастота ЦП по Windows — {mhz}\r\nЧтение страниц с диска — {reads}\r\n{note}\r\nСовпадений за секунды с обоими показателями — {hits} из {paired}. Включены файлы, отображённые в память. Это не доказывает причину рывков.\r\n")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_is_not_zero() {
        assert_eq!(Host::default().fields(), ",");
        assert!(report(&[Host::default(); 30]).contains("Недостаточно"));
    }
    #[test]
    fn only_sustained_concurrent_pressure() {
        let mut v = [Host {
            free: Some(670),
            mhz: Some(3198),
            reads: Some(1),
        }; 30];
        v[0].reads = Some(1500);
        let r = report(&v);
        assert!(r.contains("Длительного") && r.contains("3198") && r.contains("1500"));
        for s in &mut v[..10] {
            s.reads = Some(100);
        }
        assert!(report(&v).contains("без браузера"));
        for s in &mut v[..10] {
            s.free = Some(3000);
        }
        assert!(report(&v).contains("Длительного"));
    }
}
