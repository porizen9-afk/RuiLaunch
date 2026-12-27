use crate::{
    core::{self, Action, Graphics, Instance, Mode, Outcome, Res},
    platform::{self, wide, System},
};
use std::{
    cell::{Cell, OnceCell, RefCell},
    mem::zeroed,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::mpsc::{channel, Receiver, TryRecvError},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::{
        Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED},
        HiDpi::GetDpiForSystem,
        Input::KeyboardAndMouse::{EnableWindow, SetFocus},
        WindowsAndMessaging::*,
    },
};
const BG: u32 = 0x111418;
const PANEL: u32 = 0x1d2128;
const WHITE: u32 = 0xf5f6fa;
const DIM: u32 = 0xa9b1be;
const RED: u32 = 0xff5948;
const MINT: u32 = 0x55e6bd;
const WW: i32 = 700;
const HH: i32 = 532;
const IDS: [(i32, &str, i32, i32, i32, i32); 13] = [
    (112, "Графика", 206, 265, 146, 76),
    (111, "Отчёты", 574, 10, 100, 36),
    (113, "Автотест", 436, 10, 123, 36),
    (108, "Оптимизировать и играть", 26, 411, 338, 54),
    (102, "Google Play", 554, 411, 120, 54),
    (101, "Игра без фокуса", 374, 411, 170, 54),
    (103, "Путь MuMu", 14, 477, 110, 36),
    (110, "Привязать APK", 125, 477, 137, 36),
    (104, "Без изменений", 263, 477, 137, 36),
    (105, "Вернуть профиль", 532, 477, 157, 36),
    (106, "Замер и FPS", 401, 477, 130, 36),
    (109, "MuMu № 0", 224, 10, 180, 36),
    (107, "Режим", 26, 265, 170, 76),
];
enum Status {
    Bind(Res<String>, Instance, Option<i32>),
    Focused(platform::Focus, String),
    Progress(String),
    Plot(crate::frames::Chart),
    Done(Res<Outcome>),
}
struct App {
    instance: Cell<Instance>,
    focus: RefCell<Option<platform::Focus>>,
    mode: Cell<Mode>,
    graphics: Cell<Graphics>,
    dpi: i32,
    vm: RefCell<Option<PathBuf>>,
    system: RefCell<System>,
    chart: RefCell<crate::frames::Chart>,
    msg: RefCell<String>,
    color: Cell<u32>,
    rx: RefCell<Option<Receiver<Status>>>,
}
thread_local! {static STATE:OnceCell<App>=const{OnceCell::new()};}
fn rgb(c: u32) -> u32 {
    (c & 0xff) << 16 | (c & 0xff00) | ((c >> 16) & 0xff)
}
fn blend(a: u32, b: u32, t: i32) -> u32 {
    let part =
        |n: u32| ((((a >> n) & 255) * (255 - t as u32) + ((b >> n) & 255) * t as u32) / 255) << n;
    part(0) | part(8) | part(16)
}
fn scale(dpi: i32, n: i32) -> i32 {
    (dpi * n + 48) / 96
}
struct Canvas(HDC, i32);
impl Canvas {
    fn s(&self, n: i32) -> i32 {
        scale(self.1, n)
    }
    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: self.s(x),
            top: self.s(y),
            right: self.s(x + w),
            bottom: self.s(y + h),
        }
    }
    unsafe fn fill(&self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        let b = GetStockObject(DC_BRUSH);
        SetDCBrushColor(self.0, rgb(c));
        FillRect(self.0, &self.rect(x, y, w, h), b);
    }
    unsafe fn ink(&self, c: u32) {
        SelectObject(self.0, GetStockObject(DC_BRUSH));
        SelectObject(self.0, GetStockObject(NULL_PEN));
        SetDCBrushColor(self.0, rgb(c));
    }
    unsafe fn panel(&self, x: i32, y: i32, w: i32, h: i32, r: i32, c: u32) {
        let rect = self.rect(x, y, w, h);
        self.ink(c);
        RoundRect(
            self.0,
            rect.left,
            rect.top,
            rect.right + 1,
            rect.bottom + 1,
            self.s(r * 2),
            self.s(r * 2),
        );
    }
    unsafe fn poly(&self, p: &[(i32, i32)], c: u32) {
        self.ink(c);
        let points: Vec<POINT> = p
            .iter()
            .map(|(x, y)| POINT {
                x: self.s(*x),
                y: self.s(*y),
            })
            .collect();
        Polygon(self.0, points.as_ptr(), points.len() as i32);
    }
    // Coordinate primitives mirror the native GDI drawing interface.
    #[allow(clippy::too_many_arguments)]
    unsafe fn label(
        &self,
        s: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        sz: i32,
        weight: i32,
        c: u32,
        flags: u32,
    ) {
        let name = if weight >= 850 {
            "Segoe UI Black"
        } else {
            "Segoe UI"
        };
        let f = CreateFontW(
            -self.s(sz),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            wide(name).as_ptr(),
        );
        let old = SelectObject(self.0, f);
        SetBkMode(self.0, TRANSPARENT as i32);
        SetTextColor(self.0, rgb(c));
        let mut r = self.rect(x, y, w, h);
        let buf = wide(s);
        DrawTextW(
            self.0,
            buf.as_ptr(),
            -1,
            &mut r,
            flags | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(self.0, old);
        DeleteObject(f);
    }
    #[allow(clippy::too_many_arguments)]
    unsafe fn text(&self, s: &str, x: i32, y: i32, w: i32, h: i32, sz: i32, wt: i32, c: u32) {
        self.label(s, x, y, w, h, sz, wt, c, DT_SINGLELINE | DT_VCENTER)
    }
    unsafe fn banner(&self, instance: Instance) {
        // Procedural sunset, cut skyline and mountain road. No bitmap assets.
        let dc = self.0;
        let saved = SaveDC(dc);
        IntersectClipRect(dc, 0, self.s(56), self.s(WW), self.s(219));
        for x in 0..WW {
            let t = ((x - 277).max(0) * 255 / (WW - 277)).min(255);
            self.fill(x, 56, 1, 164, blend(0x1b2028, 0x69212d, t));
        }
        let cx = 558;
        let cy = 139;
        for i in -67..=67 {
            let d = ((67 * 67 - i * i) as f64).sqrt() as i32;
            if i < 6 || i % 11 > i / 15 {
                self.fill(
                    cx - d,
                    cy + i,
                    d * 2,
                    1,
                    blend(0xffbf73, 0xff3847, (i + 67) * 255 / 134),
                )
            }
        }
        self.poly(
            &[
                (302, 191),
                (381, 159),
                (415, 165),
                (458, 129),
                (488, 149),
                (517, 142),
                (552, 164),
                (612, 128),
                (634, 132),
                (683, 96),
                (720, 120),
                (720, 226),
                (302, 226),
            ],
            0x972638,
        );
        self.poly(
            &[
                (305, 197),
                (405, 167),
                (438, 175),
                (472, 153),
                (491, 168),
                (519, 160),
                (558, 186),
                (622, 158),
                (644, 161),
                (684, 147),
                (713, 160),
                (713, 224),
                (300, 230),
            ],
            0x541e30,
        );
        for (x, y, w) in [
            (380, 152, 24),
            (401, 119, 15),
            (416, 134, 11),
            (430, 143, 17),
            (449, 110, 16),
            (456, 100, 6),
            (466, 125, 17),
            (485, 140, 14),
            (500, 166, 10),
            (611, 132, 19),
            (632, 117, 15),
            (646, 98, 19),
            (672, 126, 17),
            (687, 91, 14),
        ] {
            self.fill(x, y, w, 195 - y, 0x301c2c);
            for j in (y + 6..173).step_by(7) {
                if j % 3 != 0 {
                    self.fill(x + 3, j, 3, 2, 0xde6553)
                }
            }
        }
        self.poly(
            &[
                (270, 217),
                (335, 177),
                (422, 184),
                (480, 174),
                (546, 182),
                (570, 182),
                (683, 161),
                (731, 161),
                (731, 230),
                (270, 230),
            ],
            0x171b23,
        );
        self.poly(&[(548, 182), (565, 182), (681, 219), (394, 219)], 0x41404b);
        self.poly(&[(547, 182), (550, 182), (422, 219), (397, 219)], RED);
        self.poly(&[(562, 182), (565, 182), (681, 219), (660, 219)], 0xff7954);
        self.poly(&[(553, 185), (554, 185), (539, 195), (535, 195)], 0xffd0a6);
        self.poly(&[(531, 199), (536, 199), (513, 219), (500, 219)], 0xffd0a6);
        for (x, y, w) in [
            (315, 200, 77),
            (326, 189, 70),
            (320, 211, 56),
            (353, 196, 104),
            (586, 190, 103),
            (642, 204, 62),
        ] {
            self.fill(x, y, w, 1, 0xde484d);
        }
        RestoreDC(dc, saved);
        self.text("BLACK", 25, 67, 290, 60, 54, 900, WHITE);
        self.text("RUSSIA", 25, 118, 302, 60, 54, 900, RED);
        self.text(
            &format!("MuMuPlayer    /    Эмулятор № {}", instance.id()),
            29,
            181,
            343,
            26,
            14,
            500,
            0xd3d9e3,
        );
    }
    unsafe fn paint(&self, a: &App) {
        self.fill(0, 0, WW, HH, BG);
        self.poly(&[(27, 40), (38, 16), (47, 16), (36, 40)], RED);
        self.poly(&[(40, 40), (51, 16), (60, 16), (49, 40)], 0xff9872);
        self.text("RuiLaunch", 71, 10, 184, 35, 20, 700, WHITE);
        let sys = a.system.borrow();
        self.label(
            if sys.battery {
                "От батареи"
            } else {
                "От сети"
            },
            172,
            227,
            98,
            32,
            14,
            600,
            MINT,
            DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
        );
        self.banner(a.instance.get());
        let c = a.chart.borrow();
        if let Some(avg) = c.mean {
            self.panel(302, 61, 372, 153, 12, 0x191c24);
            let now = c
                .recent
                .map(|n| format!("Сейчас {n:.1}"))
                .unwrap_or_else(|| "Итог".into());
            self.text(
                &format!("Android  /  {now}  ·  среднее {avg:.1} FPS"),
                315,
                66,
                351,
                26,
                15,
                700,
                WHITE,
            );
            self.text(&c.lows(), 315, 91, 352, 21, 13, 500, MINT);
            self.fill(316, 115, 342, 58, 0x10131a);
            for (i, &ms) in c.bars.iter().enumerate() {
                let x = 316 + (i * 342 / c.bars.len()) as i32;
                let w = (((i + 1) * 342 / c.bars.len()) as i32 + 316 - x - 1).max(1);
                let high = (ms.min(67.) * 0.85).ceil() as i32;
                self.fill(
                    x,
                    173 - high,
                    w,
                    high.max(1),
                    if ms >= 50. {
                        RED
                    } else if ms >= 25. {
                        0xffb55e
                    } else {
                        MINT
                    },
                );
            }
            self.fill(316, 159, 342, 1, 0x626979);
            self.text(
                &format!(
                    "Кадр, мс   /   пик {:.1}   ·   ≥50 мс  ×{}",
                    c.peak, c.stalls
                ),
                315,
                177,
                351,
                27,
                14,
                500,
                WHITE,
            );
        }
        let p = sys.profile;
        let enabled = a.focus.borrow().is_some();
        let tagline = if enabled {
            "ФОКУС ВКЛЮЧЁН"
        } else {
            "ФОКУС ВЫКЛ."
        };
        self.text(
            tagline,
            27,
            229,
            156,
            28,
            13,
            700,
            if enabled { MINT } else { 0xffb55e },
        );
        let refresh = if sys.hz > 1 {
            format!("   /   {} Гц", sys.hz)
        } else {
            String::new()
        };
        let hardware = format!(
            "Ядра  {}    /    ОЗУ  {:.1} ГБ{}",
            sys.cores,
            sys.ram as f64 / 1024.,
            refresh
        );
        self.label(
            &hardware,
            276,
            228,
            397,
            29,
            14,
            400,
            DIM,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
        );
        for (x, w, t, v) in [
            (
                362,
                145,
                "Разрешение",
                p.resolution
                    .map(|(w, h, _)| format!("{w} × {h}"))
                    .unwrap_or_else(|| "Исходное".into()),
            ),
            (
                517,
                157,
                "Ресурсы MuMu",
                if matches!(p.mode, Mode::Custom | Mode::Quality) {
                    "Как в MuMu".into()
                } else {
                    format!("{} ядра · {} ГБ", p.cores, p.gb)
                },
            ),
        ] {
            self.panel(x, 265, w, 76, 10, PANEL);
            self.text(t, x + 16, 273, w - 24, 22, 14, 400, DIM);
            self.text(&v, x + 14, 293, w - 17, 39, 18, 700, WHITE);
        }
        self.panel(27, 362, 9, 9, 5, a.color.get());
        self.label(
            &a.msg.borrow(),
            48,
            355,
            625,
            52,
            15,
            450,
            0xe2e6ee,
            DT_WORDBREAK,
        );
    }
    unsafe fn button(&self, d: &DRAWITEMSTRUCT, a: &App) {
        let Some(&(id, label, _, _, w, h)) = IDS.iter().find(|t| t.0 == d.CtlID as i32) else {
            return;
        };
        let label = if id == 109 {
            if a.instance.get() == Instance::Main {
                "MuMu № 0"
            } else {
                "MuMu № 1"
            }
        } else if id == 108 && a.focus.borrow().is_some() {
            "Снять фокус"
        } else {
            label
        };
        let primary = id == 108;
        let disabled = d.itemState & ODS_DISABLED != 0;
        let down = d.itemState & ODS_SELECTED != 0;
        self.fill(0, 0, w + 2, h + 2, BG);
        if id == 112 {
            self.panel(0, 0, w, h, 10, if down { 0x33474b } else { 0x1d2b2e });
            let c = if disabled { DIM } else { MINT };
            self.text("Графика", 14, 8, 105, 22, 14, 600, c);
            self.poly(&[(114, 16), (120, 22), (126, 16)], c);
            self.text(
                a.graphics.get().label(),
                14,
                28,
                125,
                39,
                18,
                700,
                if disabled { DIM } else { WHITE },
            );
            if d.itemState & ODS_FOCUS != 0 {
                self.fill(48, 71, 50, 2, MINT);
            }
            return;
        }
        if id == 107 {
            self.panel(0, 0, w, h, 10, if down { 0x464351 } else { 0x292529 });
            let color = if disabled { DIM } else { 0xff8974 };
            let kind = if a.mode.get() == Mode::Turbo {
                "Макс. FPS"
            } else {
                a.mode.get().label()
            };
            self.text(&format!("Цель · {kind}"), 15, 8, 145, 22, 14, 600, color);
            self.text(
                &if a.mode.get() == Mode::Custom {
                    "MuMu".into()
                } else {
                    format!("{} FPS", a.system.borrow().profile.fps)
                },
                15,
                28,
                119,
                39,
                23,
                700,
                WHITE,
            );
            self.poly(&[(140, 43), (147, 50), (154, 43)], color);
            if d.itemState & ODS_FOCUS != 0 {
                self.fill(59, 71, 55, 2, RED);
            }
            return;
        }
        if primary || id == 102 || id == 101 || id == 109 || id == 111 || id == 113 || down {
            self.panel(
                0,
                0,
                w,
                h,
                10,
                match (primary, disabled, down) {
                    (_, true, _) => PANEL,
                    (true, _, true) => 0xdf493b,
                    (true, _, _) => RED,
                    (false, _, true) => 0x424957,
                    _ => 0x2a303a,
                },
            );
        }
        if id == 109 {
            self.poly(&[(147, 15), (153, 21), (159, 15)], DIM);
        }
        if d.itemState & ODS_FOCUS != 0 {
            self.fill(w / 2 - 17, h - 5, 34, 2, if primary { BG } else { DIM });
        }
        let color = if disabled {
            0x818a99
        } else if primary {
            0x141418
        } else if matches!(id, 101 | 102) {
            WHITE
        } else {
            DIM
        };
        if primary {
            self.poly(&[(22, 18), (22, 36), (36, 27)], color)
        }
        self.label(
            label,
            if primary { 20 } else { 0 },
            if down { 1 } else { 0 },
            w,
            h,
            if primary {
                18
            } else if id == 102 {
                17
            } else {
                14
            },
            if primary { 700 } else { 600 },
            color,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
    }
}
impl App {
    unsafe fn note(&self, window: HWND, msg: String, c: u32) {
        self.color.set(c);
        self.msg.replace(msg);
        InvalidateRect(window, null(), 0);
    }
    unsafe fn lock(&self, window: HWND, busy: bool) {
        let exists = platform::root()
            .ok()
            .is_some_and(|p| p.join(self.instance.get().backup()).exists());
        for &(id, ..) in &IDS {
            EnableWindow(
                GetDlgItem(window, id),
                (!busy
                    && (id != 105 || exists)
                    && (!matches!(id, 101 | 103 | 109 | 110 | 112 | 113)
                        || self.focus.borrow().is_none())) as i32,
            );
        }
    }
    unsafe fn stop_focus(&self, hwnd: HWND, manual: bool) {
        KillTimer(hwnd, 3);
        KillTimer(hwnd, 4);
        let Some(mut focus) = self.focus.borrow_mut().take() else {
            return;
        };
        let restored = focus.restore();
        drop(focus);
        let msg = if !restored {
            "Не всё удалось вернуть. Проверьте режим питания Windows и приоритет MuMu."
        } else if manual {
            "Фокус выключен."
        } else {
            "Игра или приоритет MuMu больше не подтверждены. Фокус выключен."
        };
        if manual || self.rx.borrow().is_none() {
            self.note(hwnd, msg.into(), if restored { MINT } else { RED });
        }
        self.lock(hwnd, self.rx.borrow().is_some());
        let btn = GetDlgItem(hwnd, 108);
        SetWindowTextW(btn, wide("Оптимизировать и играть").as_ptr());
        InvalidateRect(btn, null(), 0);
    }
    unsafe fn click(&self, hwnd: HWND, id: i32, after_binding: bool) {
        if self.rx.borrow().is_some() {
            return;
        }
        KillTimer(hwnd, 2);
        KillTimer(hwnd, 4);
        let instance = self.instance.get();
        if matches!(id, 103 | 109 | 110 | 112) && self.focus.borrow().is_some() {
            return;
        }
        if id == 112 {
            let new = self.graphics.get().next();
            self.graphics.set(new);
            let msg=match new {
                Graphics::Keep=>"Графика останется как в MuMu. Для смены нажмите ещё раз.",
                Graphics::Vulkan=>"Vulkan · Закройте MuMu и запустите «Оптимизировать и играть». Ещё одно нажатие выберет DirectX.",
                Graphics::DirectX=>"DirectX · При запуске проверю поддержку в MuMu. Для возврата графики нажмите ещё раз.",
                Graphics::Saved=>"При следующем запуске закрытого MuMu верну графику из копии. Остальные параметры задаёт профиль.",
            };
            self.note(hwnd, msg.into(), MINT);
            InvalidateRect(GetDlgItem(hwnd, 112), null(), 0);
            return;
        }
        if id == 111 {
            if let Err(e) = platform::open_reports() {
                self.note(hwnd, e, RED);
            }
            return;
        }
        if id == 109 {
            let new = if instance == Instance::Main {
                Instance::Second
            } else {
                Instance::Main
            };
            self.chart.replace(Default::default());
            self.instance.set(new);
            self.graphics.set(Graphics::Keep);
            InvalidateRect(GetDlgItem(hwnd, 112), null(), 0);
            let btn = GetDlgItem(hwnd, 109);
            SetWindowTextW(btn, wide(&format!("MuMu № {}", new.id())).as_ptr());
            self.note(
                hwnd,
                format!(
                    "Выбран MuMu № {}. Выберите тот экземпляр, где установлена игра.",
                    new.id()
                ),
                MINT,
            );
            self.lock(hwnd, false);
            InvalidateRect(btn, null(), 0);
            return;
        }
        if id == 107 {
            self.mode.set(self.mode.get().next());
            self.system.replace(platform::system(self.mode.get()));
            let text=match self.mode.get(){
                Mode::Auto=>"Авто · исходное разрешение. На 59–60 Гц от сети выбор VSync учитывает замеры.",
                Mode::Native=>"60 FPS без VSync от сети. Разрешение сохраняется.",
                Mode::Stable60=>"Стабильные 60 · лимит 60 и VSync, без автоматического выбора синхронизации.",
                Mode::Quality=>"Максимальное качество · оставляем разрешение и ресурсы MuMu, лимит 60.",
                Mode::Eco=>"Экономичный · 30 FPS, два ядра, без ускорения Windows.",
                Mode::Custom=>"Пользовательский · заданные в MuMu ядра, ОЗУ, графика и FPS остаются без изменений.",
                Mode::Steady=>"Ровный · уменьшает лимит под частоту экрана. Нажмите ещё раз для 720p и 60 FPS.",
                Mode::Fast=>"720p · 1280 × 720 с лимитом 60 FPS. Далее 648p.",
                Mode::Balanced=>"648p · 1152 × 648, на 19% меньше пикселей, чем в 720p. Далее 90 FPS.",
                Mode::Turbo=>"Цель 90 FPS. Закройте MuMu и нажмите «Оптимизировать и играть», чтобы применить лимит.",
            };
            self.note(hwnd, text.into(), MINT);
            InvalidateRect(GetDlgItem(hwnd, 107), null(), 0);
            return;
        }
        if id == 108 && self.focus.borrow().is_some() {
            self.stop_focus(hwnd, true);
            return;
        }
        if id == 110 {
            let Some(path) = self.vm.borrow().clone().or_else(|| platform::select(hwnd)) else {
                return;
            };
            self.vm.replace(Some(path.clone()));
            let (tx, rx) = channel();
            self.rx.replace(Some(rx));
            self.lock(hwnd, true);
            SetTimer(hwnd, 1, 150, None);
            self.note(hwnd, "Проверяю открытую вкладку Android…".into(), MINT);
            std::thread::spawn(move || {
                let result =
                    platform::Exe::open(path, instance).and_then(|m| core::bind_candidate(&m));
                let _ = tx.send(Status::Bind(result, instance, None));
            });
            return;
        }
        if id == 106 || id == 113 {
            let auto = id == 113;
            if auto && (self.focus.borrow().is_some() || MessageBoxW(hwnd,
                wide("Оставьте игру открытой в одной сцене. Два замера по 30 секунд сравнят обычное и максимальное питание от сети. В конце верну режим Windows. Начать?").as_ptr(),
                wide("Автотест питания • 60 FPS").as_ptr(), MB_YESNO|MB_ICONQUESTION)!=IDYES) {return}
            self.chart.replace(Default::default());
            let selected = self.vm.borrow().clone();
            let focus = self.focus.borrow().is_some();
            let target = self.system.borrow().profile.fps;
            if focus || auto {
                ShowWindow(hwnd, SW_MINIMIZE);
            }
            let (tx, rx) = channel();
            self.rx.replace(Some(rx));
            self.lock(hwnd, true);
            SetTimer(hwnd, 1, 150, None);
            std::thread::spawn(move || {
                let note = |s: &str| {
                    let _ = tx.send(Status::Progress(s.into()));
                };
                let draw = |c| {
                    let _ = tx.send(Status::Plot(c));
                };
                let result = if auto {
                    selected
                        .ok_or_else(|| "Выберите путь MuMu.".to_string())
                        .and_then(|path| platform::experiment::compare(path, instance, note, draw))
                } else {
                    platform::probe(selected, instance, focus, target, note, draw, |_| {})
                };
                let _ = tx.send(Status::Done(result.map(|message| Outcome {
                    message,
                    game_ready: false,
                    suggested: None,
                })));
            });
            return;
        }
        let action = match id {
            101 => Action::Game,
            108 => Action::Focus,
            102 => Action::Market,
            104 => Action::Plain,
            105 => Action::Restore,
            103 => Action::Plain,
            _ => return,
        };
        if id == 103 || self.vm.borrow().is_none() {
            let Some(path) = platform::select(hwnd) else {
                return;
            };
            self.vm.replace(Some(path));
            if id == 103 {
                self.note(
                    hwnd,
                    "Путь выбран. Перед запуском проверю подпись MuMuManager.exe.".into(),
                    MINT,
                );
                return;
            }
        }
        let Some(path) = self.vm.borrow().clone() else {
            return;
        };
        if action == Action::Restore
            && MessageBoxW(
                hwnd,
                wide(&format!(
                    "Вернуть сохранённые значения FPS, графики, разрешения, ядер и памяти для MuMu № {}?",
                    instance.id()
                ))
                .as_ptr(),
                wide("RuiLaunch").as_ptr(),
                MB_YESNO | MB_ICONQUESTION,
            ) != IDYES
        {
            return;
        }
        if action == Action::Focus && !after_binding {
            offer_close(hwnd);
        }
        self.system.replace(platform::system(self.mode.get()));
        let mut profile = self.system.borrow().profile;
        if !after_binding {
            profile.graphics = self.graphics.get();
        }
        let (tx, rx) = channel();
        self.rx.replace(Some(rx));
        self.note(hwnd, "Проверяю MuMuManager.exe…".into(), MINT);
        self.lock(hwnd, true);
        SetTimer(hwnd, 1, 150, None);
        std::thread::spawn(move || {
            let result = (|| -> Res<Status> {
                let manager = platform::Exe::open(path.clone(), instance)?;
                let out = core::run(
                    &manager,
                    &platform::root()?,
                    &path.to_string_lossy(),
                    profile,
                    action,
                    |s| {
                        let _ = tx.send(Status::Progress(s.to_owned()));
                    },
                )?;
                if let Some(pkg) = out.suggested {
                    return Ok(Status::Bind(Ok(pkg), instance, Some(id)));
                }
                if out.game_ready {
                    if let Ok(dir) = platform::root() {
                        let _ = std::fs::write(dir.join("instance.txt"), instance.id());
                    }
                }
                if action == Action::Focus && out.game_ready && profile.mode != Mode::Eco {
                    let _ = tx.send(Status::Progress(
                        "Проверяю процесс игры и приоритет MuMu…".into(),
                    ));
                    let guard = platform::focus(manager, profile.mode == Mode::Auto)
                        .map_err(|e| format!("Игра запущена без фокуса. {e}"))?;
                    Ok(Status::Focused(guard, out.message))
                } else {
                    Ok(Status::Done(Ok(out)))
                }
            })();
            let _ = tx.send(result.unwrap_or_else(|e| Status::Done(Err(e))));
        });
    }
    unsafe fn tick(&self, hwnd: HWND) {
        loop {
            let res = match self.rx.borrow().as_ref() {
                Some(r) => r.try_recv(),
                None => return,
            };
            match res {
                Err(TryRecvError::Empty) => return,
                Ok(Status::Progress(s)) => self.note(hwnd, s, MINT),
                Ok(Status::Plot(c)) => {
                    self.chart.replace(c);
                    InvalidateRect(hwnd, null(), 0);
                }
                done => {
                    KillTimer(hwnd, 1);
                    self.rx.replace(None);
                    match done {
                        Ok(Status::Bind(Ok(id), instance, retry)) => {
                            let prompt=format!("В MuMu № {} найдено приложение\n{id}\n\nЭто ваша Black Russia? Сохранить пакет для запуска и замера?",instance.id());
                            if MessageBoxW(
                                hwnd,
                                wide(&prompt).as_ptr(),
                                wide("Привязать APK").as_ptr(),
                                MB_ICONQUESTION | MB_YESNO | MB_DEFBUTTON2,
                            ) == IDYES
                            {
                                match platform::root()
                                    .and_then(|dir| core::save_binding(&dir, instance, &id))
                                {
                                    Ok(()) if retry.is_some() => {
                                        self.lock(hwnd, false);
                                        self.click(hwnd, retry.unwrap(), true);
                                        return;
                                    }
                                    Ok(()) => self.note(
                                        hwnd,
                                        "APK привязан. Теперь нажмите «Оптимизировать и играть»."
                                            .into(),
                                        MINT,
                                    ),
                                    Err(e) => self.note(hwnd, e, RED),
                                }
                            } else {
                                self.note(hwnd, "Привязка не менялась.".into(), DIM);
                            }
                        }
                        Ok(Status::Bind(Err(e), _, _)) => self.note(hwnd, e, RED),
                        Ok(Status::Focused(mut guard, summary)) => {
                            let power = guard.power_status();
                            let priority = guard.optimizations();
                            self.graphics.set(Graphics::Keep);
                            InvalidateRect(GetDlgItem(hwnd, 112), null(), 0);
                            guard.start_monitor();
                            self.focus.replace(Some(guard));
                            let btn = GetDlgItem(hwnd, 108);
                            SetWindowTextW(btn, wide("Снять фокус").as_ptr());
                            InvalidateRect(btn, null(), 0);

                            self.note(hwnd, format!("{power} · {priority}\n{summary}"), MINT);
                            SetTimer(hwnd, 3, 2000, None);
                            SetTimer(hwnd, 4, 6000, None);
                        }
                        Ok(Status::Done(Ok(out))) => {
                            let mut message = out.message;
                            if out.game_ready && self.focus.borrow().is_none() {
                                message.push_str("  Игра запущена. Лаунчер закроется через 6 с.");
                                SetTimer(hwnd, 2, 6000, None);
                            }
                            self.note(hwnd, message, MINT)
                        }
                        Ok(Status::Done(Err(s))) => self.note(hwnd, s, RED),
                        _ => self.note(hwnd, "Не удалось получить ответ от MuMu.".into(), RED),
                    }
                    self.lock(hwnd, false);
                    SetFocus(GetDlgItem(
                        hwnd,
                        if self.focus.borrow().is_some() {
                            106
                        } else {
                            108
                        },
                    ));
                    return;
                }
            }
        }
    }
    unsafe fn dispatch(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match msg {
            WM_ERASEBKGND => return 1,
            WM_SIZE => {
                // Give Windows permission to reclaim the minimized launcher's
                // pages first. Never trim another process or flush file caches.
                use windows_sys::Win32::System::Threading::*;
                let info = MEMORY_PRIORITY_INFORMATION {
                    MemoryPriority: if w == SIZE_MINIMIZED as usize {
                        MEMORY_PRIORITY_LOW
                    } else {
                        MEMORY_PRIORITY_NORMAL
                    },
                };
                SetProcessInformation(
                    GetCurrentProcess(),
                    ProcessMemoryPriority,
                    (&info as *const MEMORY_PRIORITY_INFORMATION).cast(),
                    std::mem::size_of_val(&info) as u32,
                );
            }
            WM_COMMAND => {
                if w >> 16 == 0 {
                    self.click(hwnd, (w & 65535) as i32, false)
                }
            }
            WM_TIMER if w == 3 => {
                let lost = self
                    .focus
                    .borrow_mut()
                    .as_mut()
                    .is_some_and(|f| !f.active(self.rx.borrow().is_none()));
                if lost {
                    self.stop_focus(hwnd, false);
                }
            }
            WM_TIMER if w == 4 => {
                KillTimer(hwnd, 4);
                if self.focus.borrow().is_some() && self.rx.borrow().is_none() {
                    ShowWindow(hwnd, SW_MINIMIZE);
                }
            }
            WM_TIMER if w == 2 => {
                KillTimer(hwnd, 2);
                if self.rx.borrow().is_none() && self.focus.borrow().is_none() {
                    DestroyWindow(hwnd);
                }
            }
            WM_TIMER => self.tick(hwnd),
            WM_POWERBROADCAST => {
                if self.rx.borrow().is_none() {
                    self.system.replace(platform::system(self.mode.get()));
                    InvalidateRect(hwnd, null(), 0);
                    InvalidateRect(GetDlgItem(hwnd, 107), null(), 0);
                }
                return 1;
            }
            WM_DRAWITEM => {
                let d = &*(l as *const DRAWITEMSTRUCT);
                let old = SaveDC(d.hDC);
                Canvas(d.hDC, self.dpi).button(d, self);
                RestoreDC(d.hDC, old);
                return 1;
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                let b = CreateCompatibleDC(dc);
                let width = scale(self.dpi, WW);
                let height = scale(self.dpi, HH);
                let bmp = CreateCompatibleBitmap(dc, width, height);
                let old = SelectObject(b, bmp);
                Canvas(b, self.dpi).paint(self);
                BitBlt(dc, 0, 0, width, height, b, 0, 0, SRCCOPY);
                SelectObject(b, old);
                DeleteObject(bmp);
                DeleteDC(b);
                EndPaint(hwnd, &ps);
            }
            WM_CLOSE if self.rx.borrow().is_some() => {
                ShowWindow(hwnd, SW_MINIMIZE);
            }
            WM_DESTROY => {
                self.focus.borrow_mut().take();
                PostQuitMessage(0)
            }
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        0
    }
}
unsafe extern "system" fn wnd(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    STATE.with(|s| s.get().unwrap().dispatch(hwnd, msg, w, l))
}
pub fn show() {
    unsafe {
        SetProcessDPIAware();
        let name = wide("RuiLaunch.MuMu.1");
        let single = CreateMutexW(null(), 0, name.as_ptr());
        if single.is_null() {
            return;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let other = FindWindowW(name.as_ptr(), null());
            if !other.is_null() {
                ShowWindow(other, SW_RESTORE);
                SetForegroundWindow(other);
            }
            CloseHandle(single);
            return;
        }
        let h = GetModuleHandleW(null());
        let mut cls: WNDCLASSW = zeroed();
        cls.hInstance = h;
        cls.lpfnWndProc = Some(wnd);
        cls.lpszClassName = name.as_ptr();
        cls.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        cls.hIcon = LoadIconW(h, 1usize as _);
        if RegisterClassW(&cls) == 0 {
            return;
        }
        let mut area: RECT = zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0);
        let dpi = (GetDpiForSystem() as i32)
            .min((area.bottom - area.top - 70) * 96 / HH)
            .min((area.right - area.left - 24) * 96 / WW)
            .clamp(72, 240);
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let mut r = RECT {
            left: 0,
            top: 0,
            right: scale(dpi, WW),
            bottom: scale(dpi, HH),
        };
        AdjustWindowRect(&mut r, style, 0);
        let width = r.right - r.left;
        let height = r.bottom - r.top;
        let vm = platform::find();
        let found = vm.is_some();
        let msg = if found {
            "«Оптимизировать и играть» временно повышает приоритет MuMu и включает максимальную производительность от сети."
        } else {
            "Выберите MuMuManager.exe из папки установленного MuMuPlayer. Обычно он лежит в nx_main или shell."
        };
        let selected = platform::root()
            .ok()
            .and_then(|dir| std::fs::read_to_string(dir.join("instance.txt")).ok());
        let instance = if selected.as_deref() == Some("1") {
            Instance::Second
        } else {
            Instance::Main
        };
        let app = App {
            instance: Cell::new(instance),
            focus: RefCell::new(None),
            mode: Cell::new(Mode::Auto),
            graphics: Cell::new(Graphics::Keep),
            dpi,
            vm: RefCell::new(vm),
            system: RefCell::new(platform::system(Mode::Auto)),
            chart: RefCell::new(Default::default()),
            msg: RefCell::new(msg.into()),
            color: Cell::new(if found { MINT } else { 0xffb55e }),
            rx: RefCell::new(None),
        };
        STATE.with(|cell| {
            let _ = cell.set(app);
        });
        let window = CreateWindowExW(
            0,
            name.as_ptr(),
            wide("RuiLaunch  •  Black Russia").as_ptr(),
            style,
            (area.left + area.right - width) / 2,
            (area.top + area.bottom - height) / 2,
            width,
            height,
            null_mut(),
            null_mut(),
            h,
            null(),
        );
        if window.is_null() {
            return;
        }
        for (id, label, x, y, w, height) in IDS {
            let label = if id == 109 && instance == Instance::Second {
                "MuMu № 1"
            } else {
                label
            };
            CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(label).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
                scale(dpi, x),
                scale(dpi, y),
                scale(dpi, w),
                scale(dpi, height),
                window,
                id as usize as _,
                h,
                null(),
            );
        }
        STATE.with(|cell| cell.get().unwrap().lock(window, false));
        ShowWindow(window, SW_SHOW);
        SetFocus(GetDlgItem(window, 108));
        if let Ok(dir) = platform::root() {
            crate::power::recover(crate::power::win::Windows, dir.join("power-ac.txt"), || {
                MessageBoxW(window,wide("После прошлого сеанса осталась максимальная производительность. Вернуть прежний режим питания от сети?").as_ptr(),wide("RuiLaunch").as_ptr(),MB_YESNO|MB_ICONQUESTION)==IDYES
            });
        }
        let mut message: MSG = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            if message.message == WM_KEYDOWN && message.wParam == 13 {
                let id = GetDlgCtrlID(message.hwnd);
                if IDS.iter().any(|b| b.0 == id) {
                    SendMessageW(window, WM_COMMAND, id as usize, 0);
                }
            } else if IsDialogMessageW(window, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        CloseHandle(single);
    }
}

unsafe fn candidate(window: HWND) -> Option<(u32, String)> {
    use windows_sys::Win32::System::Threading::*;
    if IsWindowVisible(window) == 0 || !GetWindow(window, GW_OWNER).is_null() {
        return None;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(window, &mut pid);
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if h.is_null() {
        return None;
    }
    let mut buf = [0u16; 4096];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
    CloseHandle(h);
    if ok == 0 {
        return None;
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    let exe = std::path::Path::new(&path)
        .file_name()?
        .to_str()?
        .to_ascii_lowercase();
    matches!(
        exe.as_str(),
        "chrome.exe" | "msedge.exe" | "telegram.exe" | "discord.exe" | "firefox.exe"
    )
    .then_some((pid, exe))
}
unsafe fn offer_close(parent: HWND) {
    type List = Vec<(HWND, u32, String)>;
    unsafe extern "system" fn collect(w: HWND, data: LPARAM) -> BOOL {
        if let Some((pid, name)) = candidate(w) {
            (*(data as *mut List)).push((w, pid, name));
        }
        1
    }
    let mut list = List::new();
    EnumWindows(Some(collect), (&mut list as *mut List) as LPARAM);
    for (w, pid, name) in list {
        let mut title = [0u16; 128];
        let n = GetWindowTextW(w, title.as_mut_ptr(), 128).max(0) as usize;
        let msg=format!("Закрыть окно {name}?\n{}\n\nСначала сохраните работу. Приложение может остаться в трее. Отмена пропустит остальные окна.",String::from_utf16_lossy(&title[..n]));
        match MessageBoxW(
            parent,
            wide(&msg).as_ptr(),
            wide("RuiLaunch · Фокус").as_ptr(),
            MB_YESNOCANCEL | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) {
            IDYES if candidate(w) == Some((pid, name.clone())) => {
                PostMessageW(w, WM_CLOSE, 0, 0);
            }
            IDCANCEL => break,
            _ => {}
        }
    }
}
