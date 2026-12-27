use super::*;
use std::cell::{Cell, RefCell};
struct Vm {
    package: String,
    instance: Instance,
    apps: RefCell<Value>,
    pid: Option<u32>,
    cfg: RefCell<Value>,
    online: Cell<bool>,
    bad_mode: Cell<bool>,
    installed: Cell<bool>,
    start: Cell<bool>,
    calls: RefCell<Vec<String>>,
}
fn vm() -> Vm {
    Vm {
        package: BLACK.into(),
        instance: Instance::Main,
        apps: RefCell::new(json!({})),
        pid: Some(1537),
        cfg: RefCell::new(
            json!({"max_frame_rate":"100","resolution_mode":"tablet.1","resolution_width.custom":"1920.00000","resolution_height.custom":"1080.0","resolution_dpi.custom":280,"performance_cpu.custom":"4","performance_mem.custom":"6.0000","performance_mode":"middle","phone_number":"not for the backup"}),
        ),
        online: Cell::new(false),
        bad_mode: Cell::new(false),
        installed: Cell::new(true),
        start: Cell::new(false),
        calls: RefCell::new(vec![]),
    }
}
impl Manager for Vm {
    fn game(&self) -> String {
        self.package.clone()
    }
    fn instance(&self) -> Instance {
        self.instance
    }
    fn call(&self, args: &[&str]) -> Res<Value> {
        assert_eq!(&args[1..3], &["-v", self.instance.id()]);
        self.calls.borrow_mut().push(args.join(" "));
        Ok(match args {
            ["info", ..] => {
                json!({"index":self.instance.id(),"is_process_started":self.online.get(),"is_android_started":self.online.get(),"headless_pid":self.pid,"created_timestamp":37})
            }
            ["setting", _, _, "-aw"] => self.cfg.borrow().clone(),
            ["setting", _, _, "-k", RENDER, "-i"] => self.cfg.borrow()["meta"].clone(),
            ["setting", _, _, kv @ ..] => {
                assert!(!self.online.get());
                for pair in kv.chunks(4) {
                    assert_eq!((pair[0], pair[2]), ("-k", "-val"));
                    assert!(KEYS.contains(&pair[1]));
                    if pair[1] == RENDER && pair[3] == "vk" && self.bad_mode.get() {
                        return Err("rejected".into());
                    }
                    if pair[1] == MODE && pair[3] == "custom" && self.bad_mode.get() {
                        return Err("partial".into());
                    }
                    self.cfg.borrow_mut()[pair[1]] = json!(pair[3]);
                }
                Value::Null
            }
            ["control", _, _, "launch"] => {
                self.online.set(true);
                Value::Null
            }
            ["control", _, _, "app", "info", "-i"] => self.apps.borrow().clone(),
            ["control", _, _, "app", "info", "-pkg", pkg] => {
                json!({"state":if *pkg==BLACK&&!self.installed.get(){"not_installed"}else if self.start.get(){"running"}else{"stopped"}})
            }
            ["control", _, _, "app", "launch", "-pkg", pkg] => {
                assert!(*pkg == self.game() || *pkg == PLAY);
                self.start.set(true);
                Value::Null
            }
            _ => panic!("unexpected manager command {args:?}"),
        })
    }
}
struct Folder(PathBuf);
fn folder(id: &str) -> Folder {
    let dir = std::env::temp_dir().join(format!("ruilaunch-{}-{id}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    Folder(dir)
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn run_here(v: &Vm, d: &Folder, a: Action) -> Res<Outcome> {
    run(
        v,
        &d.0,
        "manager.exe",
        plan(4, 7580, false, 120, Mode::Auto),
        a,
        |_| {},
    )
}
#[test]
fn no_silent_low_cap() {
    for hz in [0, 60, 75, 90, 120, 144, 165, 240] {
        for battery in [true, false] {
            let p = plan(4, 7580, battery, hz, Mode::Auto);
            assert_eq!((p.fps, p.cores, p.gb, p.resolution), (60, 2, 3, None))
        }
    }
    let p = plan(6, 7600, false, 120, Mode::Auto.next().next());
    assert_eq!(
        (p.fps, p.resolution, p.cores),
        (60, Some((1280, 720, 240)), 4)
    );
    assert_eq!(Mode::Auto.next().label(), "Ровный");
}
#[test]
fn optional_cadence() {
    for (hz, limit) in [(60, 30), (120, 40), (144, 36), (90, 45)] {
        assert_eq!(plan(4, 7580, false, hz, Mode::Steady).fps, limit)
    }
}
#[test]
fn json_formats() {
    let parse = |b: &[u8]| super::parse(b, Instance::Main);
    assert_eq!(
        parse(br#"{"0":{"error_code":0,"is_process_started":true}}"#).unwrap()
            ["is_process_started"],
        true
    );
    assert_eq!(
        parse(b"info\n{\"data\":{\"index\":0}}").unwrap()["index"],
        0
    );
    assert!(parse(br#"{"0":{"error_code":3}}"#).is_err());
    assert!(parse(b"not-json").is_err());
    assert!(same("2.000000", "2"));
}
#[test]
fn settings_and_restore() {
    let v = vm();
    let d = folder("restore");
    let before = read(&v).unwrap();
    let result = run_here(&v, &d, Action::Game).unwrap();
    assert!(result.game_ready && result.message.contains("60 FPS"));
    assert!(v
        .calls
        .borrow()
        .contains(&"control -v 0 app launch -pkg com.launcher.brgame".into()));
    assert_eq!(read(&v).unwrap()[RAM], "3");
    let file = d.0.join("original.json");
    assert!(!fs::read_to_string(&file).unwrap().contains("phone"));
    let b = Store {
        file: file.clone(),
        identity: "manager.exe|0|37".into(),
    };
    assert!(restore(&v, &b).is_err());
    v.online.set(false);
    optimize(&v, plan(4, 7580, false, 60, Mode::Fast), &b).unwrap();
    assert_eq!(read(&v).unwrap()[W], "1280");
    restore(&v, &b).unwrap();
    assert_eq!(read(&v).unwrap(), before);
    assert!(!file.exists());
}
#[test]
fn partial_change_rolled_back() {
    let v = vm();
    v.bad_mode.set(true);
    let d = folder("partial");
    let b = Store {
        file: d.0.join("test.json"),
        identity: "a".into(),
    };
    let mut profile = plan(4, 7580, false, 60, Mode::Steady);
    profile.resolution = Some((1280, 720, 240));
    let result = optimize(&v, profile, &b).unwrap();
    assert!(!result.contains("1280"));
    let actual = read(&v).unwrap();
    assert_eq!(actual[W], "1920.00000");
    assert_eq!(actual[MODE], "tablet.1");
    assert_eq!(actual[FPS], "30");
}
#[test]
fn direct_open_running() {
    let v = vm();
    v.online.set(true);
    let d = folder("open");
    assert!(run_here(&v, &d, Action::Game).unwrap().game_ready);
    assert!(!v
        .calls
        .borrow()
        .iter()
        .any(|t| t.starts_with("setting") || t.contains("shutdown")));
    assert!(!d.0.join("original.json").exists())
}
#[test]
fn missing_never_opens_market_without_click() {
    let v = vm();
    v.online.set(true);
    v.installed.set(false);
    let d = folder("missing");
    assert!(!run_here(&v, &d, Action::Plain).unwrap().game_ready);
    assert!(!v
        .calls
        .borrow()
        .iter()
        .any(|a| a.contains("app launch") || a.contains(PLAY)));
    assert!(!run_here(&v, &d, Action::Market).unwrap().game_ready);
    assert!(v
        .calls
        .borrow()
        .iter()
        .any(|a| a.contains("app launch") && a.contains(PLAY)));
}
#[test]
fn fail_closed() {
    let v = vm();
    let d = folder("fail");
    let b = Store {
        file: d.0.join("test.json"),
        identity: "a".into(),
    };
    fs::write(&b.file, r#"{"id":"a","values":{"max_frame_rate":"--bad"}}"#).unwrap();
    assert!(restore(&v, &b).is_err());
    assert!(snapshot(&b.file, "wrong").is_err());
    v.cfg.borrow_mut()[FPS] = Value::Null;
    assert!(read(&v).is_err());
    assert!(!v.calls.borrow().iter().any(|t| t.contains("-val")));
}

#[test]
fn wide_reply() {
    let bytes: Vec<u8> = "\u{feff}{\"0\":{\"index\":\"0\"}}"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(parse(&bytes, Instance::Main).unwrap()["index"], "0");
}
#[test]
fn one_write_on_first_run_and_none_on_repeat() {
    let v = vm();
    let d = folder("batch");
    let b = Store {
        file: d.0.join("original.json"),
        identity: "mumu".into(),
    };
    let p = plan(4, 7580, false, 60, Mode::Auto);
    let status = optimize(&v, p, &b).unwrap();
    assert!(status.contains("исходное"));
    assert_eq!(
        v.calls
            .borrow()
            .iter()
            .filter(|s| s.contains("-val"))
            .count(),
        1
    );
    assert_eq!(v.calls.borrow().len(), 4);
    v.calls.borrow_mut().clear();
    assert_eq!(optimize(&v, p, &b).unwrap(), status);
    assert_eq!(v.calls.borrow().as_slice(), ["setting -v 0 -aw"]);
}

#[test]
fn upgrade_restores_display_only() {
    let v = vm();
    let d = folder("upgrade");
    let b = Store {
        file: d.0.join("original.json"),
        identity: "mumu".into(),
    };
    let before = read(&v).unwrap();
    for (mode, width) in [
        (Mode::Steady, "1920.00000"),
        (Mode::Balanced, "1152"),
        (Mode::Auto, "1920.00000"),
    ] {
        optimize(&v, plan(6, 7580, false, 60, mode), &b).unwrap();
        assert_eq!(read(&v).unwrap()[W], width);
    }
    let current = read(&v).unwrap();
    for key in [MODE, W, H, DPI] {
        assert_eq!(current[key], before[key]);
    }
    assert_eq!(current[FPS], "60");
    assert_eq!(current[RAM], "3");
    assert_eq!(current[CPU], "4");
}

#[test]
fn focus_only_running_game() {
    let v = vm();
    assert!(game_session(&v).is_err());
    v.online.set(true);
    assert!(game_session(&v).is_err());
    v.start.set(true);
    assert_eq!(game_session(&v).unwrap(), Some(1537));
    v.installed.set(false);
    assert!(game_session(&v).is_err());
}
#[test]
fn optional_ninety() {
    let p = plan(6, 7580, false, 60, Mode::Balanced.next());
    assert_eq!((p.fps, p.resolution), (90, None));
    assert_eq!(Mode::Turbo.next(), Mode::Native);
    assert_eq!(Mode::Native.next(), Mode::Stable60);
}

#[test]
fn focus_reuses_running_game_without_changes() {
    let v = vm();
    v.online.set(true);
    v.start.set(true);
    let d = folder("focus_active");
    assert!(run_here(&v, &d, Action::Focus).unwrap().game_ready);
    assert_eq!(game_session(&v).unwrap(), Some(1537));
    assert!(v.calls.borrow().iter().all(|c| c.contains("info")));
    assert!(!d.0.join("original.json").exists());
}
#[test]
fn focus_from_cold_start_uses_selected_cap_once() {
    let v = vm();
    let d = folder("focus_start");
    let p = plan(6, 7580, false, 60, Mode::Turbo);
    let result = run(&v, &d.0, "manager.exe", p, Action::Focus, |_| {}).unwrap();
    assert!(result.game_ready);
    assert_eq!(read(&v).unwrap()[FPS], "90");
    assert_eq!(read(&v).unwrap()[MODE], "tablet.1");
    assert_eq!(
        v.calls
            .borrow()
            .iter()
            .filter(|c| c.contains("app launch"))
            .count(),
        1
    );
    assert!(d.0.join("original.json").is_file());
    assert_eq!(game_session(&v).unwrap(), Some(1537));
}
#[test]
fn focus_does_not_boost_store() {
    let v = vm();
    v.online.set(true);
    v.installed.set(false);
    let d = folder("focus_store");
    assert!(!run_here(&v, &d, Action::Focus).unwrap().game_ready);
    assert!(game_session(&v).is_err());
}

#[test]
fn only_live_default_vm_for_metrics() {
    for (index, running, pid) in [(1, true, 999), (0, false, 999), (0, true, 0), (0, true, -1)] {
        assert!(vm_pid(
            &json!({"index":index,"is_process_started":running,"headless_pid":pid}),
            Instance::Main
        )
        .is_none());
    }
    assert_eq!(
        vm_pid(
            &json!({"index":"0","is_process_started":true,"headless_pid":"41"}),
            Instance::Main
        ),
        Some(41)
    );
}

#[test]
fn second_instance_separate_settings_and_launch() {
    let mut v = vm();
    v.instance = Instance::Second;
    let d = folder("vm1");
    assert!(run_here(&v, &d, Action::Focus).unwrap().game_ready);
    assert_eq!(game_session(&v).unwrap(), Some(1537));
    assert!(d.0.join("original-1.json").exists());
    assert!(!d.0.join("original.json").exists());
    assert!(v
        .calls
        .borrow()
        .iter()
        .all(|c| c.contains("-v 1") && !c.contains(PLAY)));
    let raw = br#"{"0":{"index":0},"1":{"index":1}}"#;
    assert_eq!(parse(raw, v.instance).unwrap()["index"], 1);
}
#[test]
fn installed_list_verifies_exact_game_when_package_query_stale() {
    let v = vm();
    v.online.set(true);
    v.installed.set(false);
    v.apps
        .replace(json!({"active":"com.android.vending","com.launcher.brgame.fake":{}}));
    assert!(app_state(&v, BLACK).is_none());
    v.apps.replace(json!({"com.launcher.brgame":{}}));
    assert_eq!(app_state(&v, BLACK).as_deref(), Some("stopped"));
    v.apps.replace(json!({"active":"com.launcher.brgame"}));
    let d = folder("fallback");
    assert!(run_here(&v, &d, Action::Focus).unwrap().game_ready);
    assert_eq!(game_session(&v).unwrap(), Some(1537));
    assert!(!v
        .calls
        .borrow()
        .iter()
        .any(|c| c.contains("launch -pkg") || c.contains(PLAY)));
}

#[test]
fn report_readback_never_uses_target_for_missing_cap() {
    assert_eq!(
        frame_limits(&json!({"max_frame_rate":"60.00","dynamic_adjust_frame_rate":true})),
        (Some(60), Some(true), None)
    );
    assert_eq!(frame_limits(&json!({})), (None, None, None));
}

#[test]
fn active_apk_without_pid_can_use_power_only() {
    let mut v = vm();
    v.pid = None;
    v.online.set(true);
    v.installed.set(false);
    v.apps.replace(
        json!({"active":"com.example.client","com.example.client":{"app_name":"Black Russia"}}),
    );
    assert_eq!(game_session(&v).unwrap(), None);
    let d = folder("active_apk");
    assert!(run_here(&v, &d, Action::Focus).unwrap().game_ready);
    assert!(v.calls.borrow().iter().all(|c| c.contains("info")));
    v.apps
        .replace(json!({"active":"other.app","com.example.client":{"app_name":"BLACK RUSSIA"}}));
    assert!(game_session(&v).is_err());
    assert_eq!(
        active_game(
            &json!({"active":"com.example;abc","com.example;abc":{"app_name":"BLACK RUSSIA"}})
        ),
        None
    );
}

#[test]
fn legacy_backup_and_frame_options_round_trip() {
    let v = vm();
    let d = folder("pace");
    let store = Store {
        file: d.0.join("original.json"),
        identity: "m".into(),
    };
    let original = read(&v).unwrap();
    store.preserve(&original).unwrap();
    v.cfg.borrow_mut()[DYNAMIC] = json!(true);
    v.cfg.borrow_mut()[SYNC] = json!("1");
    let before = read(&v).unwrap();
    let run = |battery, mode| optimize(&v, plan(6, 7600, battery, 60, mode), &store).unwrap();
    run(false, Mode::Turbo);
    assert_eq!(read(&v).unwrap()[SYNC], "0");
    assert_eq!(read(&v).unwrap()[DYNAMIC], "false");
    assert_eq!(snapshot(&store.file, "m").unwrap(), before);
    run(false, Mode::Auto);
    assert_eq!(read(&v).unwrap()[SYNC], "1");
    assert_eq!(read(&v).unwrap()[DYNAMIC], "false");
    run(true, Mode::Auto);
    assert_eq!(read(&v).unwrap()[DYNAMIC], "true");
    restore(&v, &store).unwrap();
    assert_eq!(read(&v).unwrap(), before);
}

#[test]
fn bind_installed_android_game_then_cold_start_and_focus() {
    let mut m = vm();
    let d = folder("binding");
    m.apps.replace(json!({"active":"net.example.apk/.Game"}));
    let game = bind_candidate(&m).unwrap();
    assert_eq!(game, "net.example.apk");
    assert_eq!(binding(&d.0, m.instance), BLACK);
    save_binding(&d.0, m.instance, &game).unwrap();
    assert_eq!(binding(&d.0, Instance::Second), BLACK);
    m.package = binding(&d.0, m.instance);
    m.apps.replace(json!({}));
    assert!(run_here(&m, &d, Action::Focus).unwrap().game_ready);
    assert_eq!(game_session(&m).unwrap(), Some(1537));
    assert!(m
        .calls
        .borrow()
        .iter()
        .any(|a| a.ends_with("app launch -pkg net.example.apk")));
    assert!(!m
        .calls
        .borrow()
        .iter()
        .any(|a| a.contains(PLAY) || a.contains(BLACK)));
}
#[test]
fn activity_report_rejects_non_game_and_invalid_ids() {
    assert_eq!(
        activity_package("mResumedActivity: ActivityRecord{001 u0 net.example.game/.Main t25}"),
        Some("net.example.game")
    );
    let m = vm();
    for invalid in [
        PLAY,
        "com.mumu.launcher",
        "com.android.settings",
        "com.game;exit",
        "com..app",
        "com.game -v 1",
        "app",
    ] {
        m.apps.replace(json!({"active":invalid}));
        assert!(bind_candidate(&m).is_err());
    }
    assert!(activity_package("previousActivity: x net.example.old/.Main").is_none());
}
#[test]
fn sync_only_for_matching_display_and_reversible() {
    let v = vm();
    let d = folder("vsync");
    let b = Store {
        file: d.0.join("original.json"),
        identity: "m".into(),
    };
    v.cfg.borrow_mut()[SYNC] = json!("false");
    let profile = |hz, mode| plan(6, 7580, false, hz, mode);
    for hz in [59, 60] {
        let p = profile(hz, Mode::Auto);
        assert_eq!(
            (p.cores, p.gb, p.fps, p.resolution, p.vsync),
            (4, 3, 60, None, Some(true))
        );
        optimize(&v, p, &b).unwrap();
        assert_eq!(read(&v).unwrap()[SYNC], "true");
        let p = profile(hz, Mode::Native);
        assert_eq!((p.fps, p.resolution), (60, None));
        optimize(&v, p, &b).unwrap();
        assert_eq!(read(&v).unwrap()[SYNC], "false");
    }
    for hz in [0, 75, 120, 144] {
        assert_eq!(profile(hz, Mode::Auto).vsync, None);
    }
    assert_eq!(plan(6, 7580, true, 60, Mode::Auto).vsync, None);
    optimize(&v, profile(60, Mode::Auto), &b).unwrap();
    restore(&v, &b).unwrap();
    assert_eq!(read(&v).unwrap()[SYNC], "false");
}
#[test]
fn alternative_apk_requires_confirmation_and_unique_name() {
    let v = vm();
    v.online.set(true);
    v.installed.set(false);
    v.apps
        .replace(json!({"net.example.br":{"appName":"Black Russia"}}));
    let d = folder("alternate");
    let r = run_here(&v, &d, Action::Focus).unwrap();
    assert_eq!(r.suggested.as_deref(), Some("net.example.br"));
    assert!(!r.game_ready && v.calls.borrow().iter().all(|c| !c.contains("launch -pkg")));
    v.apps.borrow_mut()["net.example.second"] = json!({"label":"BLACKRUSSIA"});
    assert_eq!(suggested_game(&v.apps.borrow()), None);
    assert_eq!(
        suggested_game(&json!({"com.android.vending":{"label":"BLACK RUSSIA"}})),
        None
    );
    v.apps.borrow_mut()["active"] = json!({"packageName":"net.example.br/.Activity"});
    assert_eq!(active_game(&v.apps.borrow()), Some("net.example.br"));
}
#[test]
fn only_distinct_window_and_vm_ids_in_selected_instance() {
    let mut v = json!({"index":"0","is_process_started":true,"pid":123,"headless_pid":567,"main_wnd":"00840F4E"});
    let ids = session_ids(&v, Instance::Main);
    assert_eq!(
        ids,
        Session {
            vm: Some(567),
            player: Some((123, 0x840F4E))
        }
    );
    assert_eq!(session_ids(&v, Instance::Second), Session::default());
    v["pid"] = json!(567);
    assert_eq!(session_ids(&v, Instance::Main).player, None);
    v["pid"] = json!(123);
    for name in ["", "0", "not_a_window", "-1"] {
        v["main_wnd"] = json!(name);
        assert_eq!(session_ids(&v, Instance::Main).player, None);
    }
    v["is_process_started"] = json!(false);
    assert_eq!(session_ids(&v, Instance::Main), Session::default());
}
#[test]
fn graphics_is_optional_and_upgrades_an_old_backup() {
    let v = vm();
    let d = folder("graphics");
    let store = Store {
        file: d.0.join("original.json"),
        identity: "m".into(),
    };
    let mut p = plan(6, 7600, false, 60, Mode::Auto);
    v.cfg.borrow_mut()[RENDER] = json!("dx11");
    let original = read(&v).unwrap();
    optimize(&v, p, &store).unwrap();
    assert!(!snapshot(&store.file, "m").unwrap().contains_key(RENDER));
    assert!(!v.calls.borrow().iter().any(|a| a.contains(RENDER)));
    p.graphics = Graphics::Vulkan;
    v.calls.borrow_mut().clear();
    assert!(optimize(&v, p, &store).is_err());
    assert!(v.calls.borrow().iter().all(|c| !c.contains("-val")));
    v.cfg.borrow_mut()["meta"] = json!({"renderer_mode":{"option_values":["vk","dx11"]}});
    optimize(&v, p, &store).unwrap();
    assert_eq!(read(&v).unwrap()[RENDER], "vk");
    assert_eq!(read(&v).unwrap()[W], original[W]);
    assert_eq!(snapshot(&store.file, "m").unwrap()[RENDER], "dx11");
    p.graphics = Graphics::Keep;
    optimize(&v, p, &store).unwrap();
    assert_eq!(read(&v).unwrap()[RENDER], "vk");
    p.graphics = Graphics::Saved;
    optimize(&v, p, &store).unwrap();
    assert_eq!(read(&v).unwrap()[RENDER], "dx11");
    p.graphics = Graphics::Vulkan;
    optimize(&v, p, &store).unwrap();
    restore(&v, &store).unwrap();
    assert_eq!(read(&v).unwrap(), original);
}
#[test]
fn rejected_graphics_rolls_back_all_changes() {
    let v = vm();
    let d = folder("reject_vk");
    v.cfg.borrow_mut()[RENDER] = json!("dx");
    v.cfg.borrow_mut()["meta"] = json!({"options":["vk","dx"]});
    v.bad_mode.set(true);
    let mut p = plan(6, 7600, false, 60, Mode::Auto);
    p.graphics = Graphics::Vulkan;
    let original = read(&v).unwrap();
    assert!(run(&v, &d.0, "manager.exe", p, Action::Focus, |_| {}).is_err());
    assert_eq!(read(&v).unwrap(), original);
    assert!(!v.online.get());
}
#[test]
fn no_graphics_write_or_relaunch_on_live_vm() {
    let v = vm();
    v.online.set(true);
    let d = folder("live_graphics");
    let mut p = plan(6, 7600, false, 60, Mode::Auto);
    p.graphics = Graphics::DirectX;
    assert!(run(&v, &d.0, "manager.exe", p, Action::Game, |_| {}).is_err());
    assert_eq!(v.calls.borrow().as_slice(), ["info -v 0"]);
}
#[test]
fn learns_only_with_matching_measurements_and_restores() {
    let v = vm();
    let d = folder("vsync-compare");
    v.cfg.borrow_mut()[RENDER] = json!("vk");
    v.cfg.borrow_mut()[DYNAMIC] = json!("true");
    v.cfg.borrow_mut()[SYNC] = json!("1");
    let game = BLACK;
    let instance = Instance::Main;
    let store = Store {
        file: d.0.join("original.json"),
        identity: "manager.exe|0|37".into(),
    };
    let p = plan(6, 7600, false, 60, Mode::Auto);
    let measure = |synchronized: bool| {
        let mut frames = crate::frames::Frames::default();
        for sec in [0u32, 5, 10, 15, 20, 25] {
            let mut raw = String::from("16666667\n");
            let mut t = (sec as u64 + 1) * 1_000_000_000;
            for i in 0..100 {
                t += if synchronized && i % 5 == 1 {
                    33_333_334
                } else {
                    16_666_667
                };
                raw.push_str(&format!("1 {t} 1\n"));
            }
            frames.record(sec, &raw);
        }
        let trial = pace::Trial::from_settings(
            &v.cfg.borrow(),
            Path::new("manager.exe"),
            instance,
            game,
            60,
        )
        .unwrap();
        trial.save(&d.0, &frames).unwrap()
    };
    optimize(&v, p, &store).unwrap();
    assert_eq!(renderer(&v.cfg.borrow()).as_deref(), Some("vk"));
    assert!(measure(true).contains("повторите"));
    assert!(!pace::prefer_unsynced(
        &d.0,
        "manager.exe",
        &v,
        p,
        &store,
        &read(&v).unwrap()
    ));
    optimize(&v, plan(6, 7600, false, 60, Mode::Native), &store).unwrap();
    assert!(measure(false).contains("выберет"));
    assert!(pace::prefer_unsynced(
        &d.0,
        "manager.exe",
        &v,
        p,
        &store,
        &read(&v).unwrap()
    ));
    assert!(!pace::prefer_unsynced(
        &d.0,
        "other.exe",
        &v,
        p,
        &store,
        &read(&v).unwrap()
    ));
    v.cfg.borrow_mut()[RENDER] = json!("dx11");
    assert!(!pace::prefer_unsynced(
        &d.0,
        "manager.exe",
        &v,
        p,
        &store,
        &read(&v).unwrap()
    ));
    v.cfg.borrow_mut()[RENDER] = json!("vk");
    v.cfg.borrow_mut()[SYNC] = json!("1");
    v.start.set(true);
    let o = run(&v, &d.0, "manager.exe", p, Action::Focus, |_| {}).unwrap();
    assert!(o.game_ready);
    assert_eq!(read(&v).unwrap()[SYNC], "0");
    v.online.set(false);
    run(&v, &d.0, "manager.exe", p, Action::Restore, |_| {}).unwrap();
    assert_eq!(read(&v).unwrap()[SYNC], "1");
    assert!(!d.0.join("pace-0.json").exists());
}

#[test]
fn keep_actual_display_and_accept_nx_vm_pid() {
    let v = vm();
    let dir = folder("nx_display");
    let store = Store {
        file: dir.0.join("original.json"),
        identity: "m".into(),
    };
    optimize(&v, plan(6, 7561, false, 60, Mode::Auto), &store).unwrap();
    v.cfg.borrow_mut()[W] = json!("1600.000000");
    v.cfg.borrow_mut()[H] = json!("900.000000");
    for mode in [
        Mode::Auto,
        Mode::Steady,
        Mode::Eco,
        Mode::Stable60,
        Mode::Quality,
        Mode::Turbo,
    ] {
        let p = plan(6, 7561, false, 60, mode);
        assert!(p.resolution.is_none());
        optimize(&v, p, &store).unwrap();
        assert_eq!(read(&v).unwrap()[W], "1600.000000");
    }
    assert_eq!(
        vm_pid(
            &json!({"index":0,"is_process_started":true,"vm_pid":19,"pid":25}),
            Instance::Main
        ),
        Some(19)
    );
}
