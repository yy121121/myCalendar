//! Kindle 三段式应用：时间日期+天气 / 万年历+农历 / 局域网待办。

use std::cell::RefCell;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use my_calendar::backlight;
use my_calendar::battery;
use my_calendar::calendar;
use my_calendar::fonts;
use my_calendar::gui::{request_full_refresh, restore_framework, Gui};
use my_calendar::http;
use my_calendar::lunar;
use my_calendar::power;
use my_calendar::qr;
use my_calendar::settings::{self, Settings};
use my_calendar::ssh;
use my_calendar::todo::{self, TodoData};
use my_calendar::weather::{self, Weather};
use slint::{ModelRc, VecModel};

slint::include_modules!();

// 调试钩子：启动时是否延迟弹出亮度框（正常运行不设置，无开销）
thread_local! {
    static SHOW_POPUP_AFTER: Cell<Option<()>> = const { Cell::new(None) };
    static SHOW_POPUP_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    static SHOW_ABOUT_AFTER: Cell<Option<()>> = const { Cell::new(None) };
    static SHOW_ABOUT_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    static SHOW_SETTINGS_AFTER: Cell<Option<()>> = const { Cell::new(None) };
    static SHOW_SETTINGS_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    static SHOW_CITY_PANEL_AFTER: Cell<Option<()>> = const { Cell::new(None) };
    static SHOW_CITY_PANEL_AT: Cell<Option<Instant>> = const { Cell::new(None) };
}

const WEEKDAYS: [&str; 7] = [
    "星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六",
];
// 待办列表行高（细项挂在主项下，一页按高度预算动态切分）。
// 待办区从 y=911 到分割线 y=1362，可用 451px；行高压缩后一页能多放一条主项。
// 必须与 main.slint 里待办行的 height 保持一致（主项 72 / 细项 48）。
const MAIN_ROW_H: f32 = 72.0;
const SUB_ROW_H: f32 = 48.0;
const PAGE_H: f32 = 451.0;

/// 一条待办 + 其细项扁平化后的【渲染行】。
struct TodoRow {
    todo_index: usize,   // 全局主项索引（回调定位用）
    sub_index: i32,      // -1 = 主项；>=0 = 细项索引
    text: String,
    done: bool,
    done_at: String,
    mark: String,        // 主项为空；细项为 ①②③…
    is_main: bool,
}

/// 把所有待办（含细项）按高度预算切成若干页。
fn build_pages(todos: &[todo::Todo]) -> Vec<Vec<TodoRow>> {
    let mut pages: Vec<Vec<TodoRow>> = vec![Vec::new()];
    let mut used = 0.0f32;
    let marks = ['①', '②', '③', '④', '⑤', '⑥', '⑦', '⑧', '⑨', '⑩'];

    let mut push_row = |row: TodoRow, h: f32| {
        // 一页放不下则换页（保证每页至少有一行，避免死循环）
        if used + h > PAGE_H && !pages.last().map_or(true, |p| p.is_empty()) {
            pages.push(Vec::new());
            used = 0.0;
        }
        used += h;
        pages.last_mut().expect("pages 恒非空").push(row);
    };

    for (ti, t) in todos.iter().enumerate() {
        push_row(TodoRow {
            todo_index: ti,
            sub_index: -1,
            text: t.text.clone(),
            done: t.done,
            done_at: t.done_at.clone(),
            mark: String::new(),
            is_main: true,
        }, MAIN_ROW_H);

        for (si, s) in t.subtasks.iter().enumerate() {
            let mark = marks.get(si)
                .map(|c| c.to_string())
                .unwrap_or_else(|| format!("({})", si + 1));
            push_row(TodoRow {
                todo_index: ti,
                sub_index: si as i32,
                text: s.text.clone(),
                done: s.done,
                done_at: s.done_at.clone(),
                mark,
                is_main: false,
            }, SUB_ROW_H);
        }
    }
    pages
}

/// 应用全局状态（Slint 回调是 FnMut，用 Rc<RefCell> 共享）
struct State {
    view_year: i32,
    view_month: u32,
    todos: Vec<todo::Todo>,
    page: usize,
    today: (i32, u32, u32),
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut gui = Gui::init()?;
    fonts::register_cjk_fonts();
    gui.fullscreen();

    let ui = App::new()?;
    // 方案 C：把物理/设计缩放比写进 UI，.slint 里所有坐标乘 sx/sy，
    // Slint 直接按真实 fb 尺寸渲染（无离屏画布、无触摸逆映射）。
    let (sx, sy) = gui.scale();
    ui.set_sx(sx);
    ui.set_sy(sy);
    eprintln!("[gui] UI scale sx={sx:.3} sy={sy:.3}");

    let state = Rc::new(RefCell::new(State {
        view_year: 2026,
        view_month: 11,
        todos: Vec::new(),
        page: 0,
        today: local_ymd(),
    }));

    // ---------- 初始化三段数据 ----------
    apply_clock(&ui);
    apply_date(&ui);
    // 天气首次拉取在 cfg 加载后进行（需传入配置城市）
    // 初始化 SSH 开关状态（应用自身管理的 dropbear）
    ui.set_ssh_enabled(ssh::is_running());

    let (ty, tm, td) = state.borrow().today;
    state.borrow_mut().view_year = ty;
    state.borrow_mut().view_month = tm;
    apply_calendar(&ui, ty, tm, (ty, tm, td));

    let (data, offline) = todo::fetch_with_status();
    eprintln!("[todo] fetch: {} items, offline={}",
              data.as_ref().map(|d| d.total).unwrap_or(0), offline);
    apply_todos(&ui, &state, data, offline);

    // ---------- 回调：退出（恢复 Kindle 系统界面）----------
    // 启动时用 killall -STOP awesome 冻结了窗口管理器，退出必须恢复它，
    // 否则系统 framework 界面画不出来；再通知 appmgrd 回主界面。
    ui.on_quit_requested(|| {
        eprintln!("[quit] 恢复 awesome + framework，返回 Kindle 主界面");
        let _ = std::process::Command::new("killall")
            .args(["-CONT", "awesome"])
            .status();
        let _ = std::process::Command::new("lipc-set-prop")
            .args(["com.lab126.appmgrd", "start", "app://com.lab126.booklet.home"])
            .status();
        restore_framework();
        std::process::exit(0);
    });

    // 调试钩子：SHOW_LIGHT_POPUP=1 → 启动 3 秒后弹出亮度框（用于抓屏验证布局）
    if std::env::var("SHOW_LIGHT_POPUP").is_ok() {
        SHOW_POPUP_AFTER.with(|t| t.set(Some(())));
        SHOW_POPUP_AT.with(|t| t.set(Some(Instant::now())));
    }
    // 调试钩子：SHOW_ABOUT=1 → 启动 3 秒后自动打开关于对话框（用于抓屏验证）
    if std::env::var("SHOW_ABOUT").is_ok() {
        SHOW_ABOUT_AFTER.with(|t| t.set(Some(())));
        SHOW_ABOUT_AT.with(|t| t.set(Some(Instant::now())));
    }
    if std::env::var("SHOW_SETTINGS").is_ok() {
        SHOW_SETTINGS_AFTER.with(|t| t.set(Some(())));
        SHOW_SETTINGS_AT.with(|t| t.set(Some(Instant::now())));
    }
    if std::env::var("SHOW_CITY_PANEL").is_ok() {
        SHOW_CITY_PANEL_AFTER.with(|t| t.set(Some(())));
        SHOW_CITY_PANEL_AT.with(|t| t.set(Some(Instant::now())));
    }
    // 全局配置（设置弹窗会更新它，主循环读取它）
    let cfg = Rc::new(RefCell::new(settings::load()));

    // 天气后台拉取的共享槽（回调与主循环共用，需在回调注册前创建）
    let weather_req: Arc<Mutex<Option<Result<Weather, String>>>> =
        Arc::new(Mutex::new(None));
    let weather_busy = Arc::new(Mutex::new(false));
    // 城市切换后强制立即拉天气的标志（主循环 tick 检测）
    let weather_force = Arc::new(Mutex::new(false));

    // 用配置城市拉首次天气
    apply_weather(&ui, weather::fetch(&cfg.borrow().city));
    ui.set_weather_city(cfg.borrow().city.clone().into());

    // ---------- 夜间模式（黑白反色）----------
    // 标志放渲染器里，切换时整窗重绘 + GC16 全刷；配置持久化到 settings.json。
    let night_flag = gui.night_flag();
    {
        let on = cfg.borrow().night_mode;
        night_flag.store(on, Ordering::Relaxed);
        ui.set_night_mode(on);
    }
    {
        let ui_weak = ui.as_weak();
        let flag = night_flag.clone();
        let cfg_night = cfg.clone();
        ui.on_night_toggle(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let on = !ui.get_night_mode();
            ui.set_night_mode(on);
            flag.store(on, Ordering::Relaxed);
            cfg_night.borrow_mut().night_mode = on;
            if let Err(e) = settings::save(&cfg_night.borrow()) {
                eprintln!("[night] 保存设置失败: {e}");
            }
            request_full_refresh();
            eprintln!("[night] 夜间模式 {}", if on { "开" } else { "关" });
        });
    }

    // ---------- 回调：背光开关与亮度滑动（竖直弹出框） ----------
    {
        // 记住上次开启时的亮度，用于再次开启时恢复
        let last_level = Rc::new(RefCell::new(None::<u32>));
        let ui_weak = ui.as_weak();
        let ll_toggle = last_level.clone();
        ui.on_backlight_toggle(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let currently_on = ui.get_backlight_on();
            if currently_on {
                // 已开灯：再点灯泡 = 关灯（保留档位信息）
                let _ = backlight::set_level(0);
                ui.set_backlight_on(false);
                ui.set_light_popup_open(false);
                eprintln!("[backlight] 关 (保留 level={}/24)", ui.get_backlight_level());
            } else {
                // 关灯：恢复上次档位（默认 12）并开灯
                let restore = (*ll_toggle.borrow()).unwrap_or(12);
                let _ = backlight::set_level(restore);
                *ll_toggle.borrow_mut() = Some(restore);
                ui.set_backlight_on(true);
                ui.set_backlight_level(restore as i32);
                ui.set_backlight_ratio(backlight::level_ratio(restore));
                ui.set_backlight_level_text(backlight::level_text(restore).into());
                // 开灯即弹出调节框（触摸框外任意位置关闭）
                ui.set_light_popup_open(true);
                eprintln!("[backlight] 开 (level={}/24) 弹出调节框", restore);
            }
            request_full_refresh();
        });

        // 关闭弹出框（触摸框外蒙层）
        let ui_weak = ui.as_weak();
        ui.on_light_popup_close(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            if ui.get_light_popup_open() {
                ui.set_light_popup_open(false);
                request_full_refresh();
                eprintln!("[backlight] 弹出框关闭（触摸外部）");
            }
        });

        // 竖直滑条换算（与设计坐标一致）：
        //   轨道长 254px，滑块直径 34px（半径 17px），圆心行程 220px
        //   顶部 = 24 档（最亮），底部 = 0 档（关）
        //   圆心（轨道内偏移）= 半径 + 行程*(1 - ratio)
        //   档位 level = round((1 - (圆心偏移 - 半径)/行程) * 24)
        const KNOB_RADIUS: f32 = 17.0;
        const TRACK_SPAN: f32 = 220.0;
        const LEVELS_F: f32 = 24.0;

        // 抓取偏移：拖动开始时记录「手指位置 - 滑块圆心」，之后按此补偿，
        // 使滑块真正跟手（按住滑块拖动时不会跳动）。
        let grab: Rc<RefCell<Option<f32>>> = Rc::new(RefCell::new(None));
        let dragging = Rc::new(RefCell::new(false));
        let ui_weak = ui.as_weak();
        let g = grab.clone();
        let dg = dragging.clone();
        let ll_drag = last_level.clone();
        ui.on_backlight_drag(move |offset| {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let mut gb = g.borrow_mut();
            if gb.is_none() {
                let ratio = backlight::level_ratio(ui.get_backlight_level() as u32);
                let knob_center = KNOB_RADIUS + TRACK_SPAN * (1.0 - ratio);
                *gb = Some(offset - knob_center);
                *dg.borrow_mut() = true;
            }
            // 手指滑出轨道时 mouse-y 会超出范围，夹到有效行程内
            let eff = (offset - gb.unwrap_or(0.0)).clamp(KNOB_RADIUS, KNOB_RADIUS + TRACK_SPAN);
            drop(gb);
            let ratio = 1.0 - (eff - KNOB_RADIUS) / TRACK_SPAN;
            let level = (ratio * LEVELS_F).round().clamp(0.0, LEVELS_F) as u32;
            if level == ui.get_backlight_level() as u32 {
                return;
            }
            // 拖到 0 档即关灯
            if level == 0 {
                let _ = backlight::set_level(0);
                ui.set_backlight_on(false);
                ui.set_backlight_level(0);
                ui.set_backlight_ratio(0.0);
                ui.set_backlight_level_text("0".into());
                return;
            }
            if let Err(e) = backlight::set_level(level) {
                eprintln!("[backlight] set failed: {e}");
                return;
            }
            if !ui.get_backlight_on() {
                ui.set_backlight_on(true);
            }
            *ll_drag.borrow_mut() = Some(level);
            ui.set_backlight_level(level as i32);
            ui.set_backlight_ratio(backlight::level_ratio(level));
            ui.set_backlight_level_text(backlight::level_text(level).into());
        });

        // 松手：重置抓取偏移；若未曾拖动（纯点击）则直接定位到点击处
        {
            let ui_weak = ui.as_weak();
            let g = grab.clone();
            let dg = dragging.clone();
            let ll2 = last_level.clone();
            ui.on_backlight_release(move |offset| {
                let Some(ui) = ui_weak.upgrade() else { return; };
                let was_dragging = *dg.borrow();
                *dg.borrow_mut() = false;
                *g.borrow_mut() = None;
                if !was_dragging {
                    let eff = offset.clamp(KNOB_RADIUS, KNOB_RADIUS + TRACK_SPAN);
                    let ratio = 1.0 - (eff - KNOB_RADIUS) / TRACK_SPAN;
                    let level = (ratio * LEVELS_F).round().clamp(0.0, LEVELS_F) as u32;
                    if level != ui.get_backlight_level() as u32 {
                        let _ = backlight::set_level(level);
                        if level == 0 {
                            ui.set_backlight_on(false);
                        } else {
                            if !ui.get_backlight_on() { ui.set_backlight_on(true); }
                            *ll2.borrow_mut() = Some(level);
                        }
                        ui.set_backlight_level(level as i32);
                        ui.set_backlight_ratio(backlight::level_ratio(level));
                        ui.set_backlight_level_text(backlight::level_text(level).into());
                    }
                }
            });
        }

        // 初始化：读取当前前光状态（弹窗默认关闭）
        let lvl = backlight::current_level();
        ui.set_backlight_on(lvl > 0);
        ui.set_backlight_level(lvl as i32);
        ui.set_backlight_ratio(backlight::level_ratio(lvl));
        ui.set_backlight_level_text(backlight::level_text(lvl).into());
        ui.set_light_popup_open(false);
        if lvl > 0 {
            *last_level.borrow_mut() = Some(lvl);
        }
        eprintln!(
            "[backlight] 初始状态: {} (level={}/24, max={})",
            if lvl > 0 { "开" } else { "关" },
            lvl,
            backlight::max_brightness()
        );

        // ---------- 色温（仅 Oasis3 等支持 natural light 的机型）----------
        let has_amber = backlight::amber_available();
        ui.set_amber_available(has_amber);
        if has_amber {
            let a = backlight::amber_level();
            ui.set_amber_level(a as i32);
            ui.set_amber_ratio(backlight::level_ratio(a));
            ui.set_amber_level_text(backlight::level_text(a).into());
            eprintln!("[backlight] 色温可用 (level={}/24)", a);
        }

        // 色温拖动/点击回调（竖直，与亮度同构）
        let amber_grab: Rc<RefCell<Option<f32>>> = Rc::new(RefCell::new(None));
        let amber_dragging = Rc::new(RefCell::new(false));
        {
            let ui_weak = ui.as_weak();
            let ag = amber_grab.clone();
            let ad = amber_dragging.clone();
            ui.on_amber_drag(move |offset| {
                let Some(ui) = ui_weak.upgrade() else { return; };
                let mut g = ag.borrow_mut();
                if g.is_none() {
                    let ratio = backlight::level_ratio(ui.get_amber_level() as u32);
                    let knob = KNOB_RADIUS + TRACK_SPAN * (1.0 - ratio);
                    *g = Some(offset - knob);
                    *ad.borrow_mut() = true;
                }
                let eff = (offset - g.unwrap_or(0.0)).clamp(KNOB_RADIUS, KNOB_RADIUS + TRACK_SPAN);
                drop(g);
                let ratio = 1.0 - (eff - KNOB_RADIUS) / TRACK_SPAN;
                let level = (ratio * LEVELS_F).round().clamp(0.0, LEVELS_F) as u32;
                if level == ui.get_amber_level() as u32 { return; }
                if let Err(e) = backlight::set_amber(level) {
                    eprintln!("[backlight] set_amber failed: {e}");
                    return;
                }
                ui.set_amber_level(level as i32);
                ui.set_amber_ratio(backlight::level_ratio(level));
                ui.set_amber_level_text(backlight::level_text(level).into());
            });
        }
        {
            let ui_weak = ui.as_weak();
            let ag = amber_grab.clone();
            let ad = amber_dragging.clone();
            ui.on_amber_release(move |offset| {
                let Some(ui) = ui_weak.upgrade() else { return; };
                let was_dragging = *ad.borrow();
                *ad.borrow_mut() = false;
                *ag.borrow_mut() = None;
                if !was_dragging {
                    let eff = offset.clamp(KNOB_RADIUS, KNOB_RADIUS + TRACK_SPAN);
                    let ratio = 1.0 - (eff - KNOB_RADIUS) / TRACK_SPAN;
                    let level = (ratio * LEVELS_F).round().clamp(0.0, LEVELS_F) as u32;
                    if level != ui.get_amber_level() as u32 {
                        let _ = backlight::set_amber(level);
                        ui.set_amber_level(level as i32);
                        ui.set_amber_ratio(backlight::level_ratio(level));
                        ui.set_amber_level_text(backlight::level_text(level).into());
                    }
                }
            });
        }
    }

    // ---------- 回调：设置弹窗 ----------
    {
        // 打开弹窗：把当前配置回填到 UI
        let ui_weak = ui.as_weak();
        let cfg_open = cfg.clone();
        ui.on_settings_requested(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let mut c = cfg_open.borrow_mut();
            ui.set_clock_interval(c.clock_interval_secs as i32);
            ui.set_weather_interval(c.weather_interval_secs as i32);
            // 以实际进程状态为准（应用重启后 dropbear/http 不自动恢复，配置可能残留 true）
            let ssh_running = ssh::is_running();
            ui.set_ssh_enabled(ssh_running);
            c.ssh_enabled = ssh_running;
            ui.set_ssh_no_password(c.ssh_no_password);
            refresh_ssh_info(&ui, &c);
            let web_running = http::is_running();
            ui.set_web_enabled(web_running);
            c.web_enabled = web_running;
            refresh_web_info(&ui, &c);
            drop(c);
            ui.set_settings_open(true);
            request_full_refresh();
        });

        // 选择时钟刷新间隔
        let ui_weak = ui.as_weak();
        let cfg_clock = cfg.clone();
        ui.on_settings_pick_clock(move |secs| {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let secs = secs as u32;
            let mut c = cfg_clock.borrow_mut();
            c.clock_interval_secs = secs;
            let snapshot = c.clone();
            drop(c);
            ui.set_clock_interval(secs as i32);
            if let Err(e) = settings::save(&snapshot) {
                eprintln!("[settings] save failed: {e}");
            }
            // 局部刷：仅选项反白切换
        });

        // 选择天气刷新间隔
        let ui_weak = ui.as_weak();
        let cfg_weather = cfg.clone();
        ui.on_settings_pick_weather(move |secs| {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let secs = secs as u32;
            let mut c = cfg_weather.borrow_mut();
            c.weather_interval_secs = secs;
            let snapshot = c.clone();
            drop(c);
            ui.set_weather_interval(secs as i32);
            if let Err(e) = settings::save(&snapshot) {
                eprintln!("[settings] save failed: {e}");
            }
            // 局部刷：仅选项反白切换
        });

        // 天气城市：打开选择面板
        let ui_weak = ui.as_weak();
        ui.on_city_panel_open_requested(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            ui.set_city_panel_open(true);
            request_full_refresh();
        });

        // 天气城市：选中某城市 → 写配置 + 标记主循环立即重新拉天气
        let ui_weak = ui.as_weak();
        let cfg_city = cfg.clone();
        let force_city = weather_force.clone();
        ui.on_city_picked(move |city| {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let city = city.trim().to_string();
            if city.is_empty() { return; }
            {
                let mut c = cfg_city.borrow_mut();
                c.city = city.clone();
                let snapshot = c.clone();
                if let Err(e) = settings::save(&snapshot) {
                    eprintln!("[city] 保存失败: {e}");
                }
            }
            ui.set_weather_city(city.clone().into());
            ui.set_city_panel_open(false);
            // 主循环 tick 检测到 force 标志后立即用新城市拉天气
            *force_city.lock().unwrap_or_else(|e| e.into_inner()) = true;
            request_full_refresh();
            eprintln!("[city] 已选城市: {city}");
        });

        // 天气城市：关闭选择面板
        let ui_weak = ui.as_weak();
        ui.on_city_panel_close(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            ui.set_city_panel_open(false);
            request_full_refresh();
        });

        // 关闭弹窗
        let ui_weak = ui.as_weak();
        ui.on_settings_close(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            ui.set_settings_open(false);
            request_full_refresh();
        });

        // 关于对话框：打开（填充机型/系统/固件/编译日期）
        let ui_weak = ui.as_weak();
        ui.on_about_requested(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            ui.set_about_model(device_model().into());
            ui.set_about_system(system_kernel().into());
            ui.set_about_firmware(firmware_version().into());
            ui.set_about_build_date(env!("BUILD_DATE").into());
            ui.set_about_version(env!("APP_VERSION_DISPLAY").into());
            ui.set_about_open(true);
            request_full_refresh();
        });

        // 关于对话框：关闭
        let ui_weak = ui.as_weak();
        ui.on_about_close(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            ui.set_about_open(false);
            request_full_refresh();
        });

        // SSH 开关
        let ui_weak = ui.as_weak();
        let cfg_ssh = cfg.clone();
        ui.on_ssh_toggle(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let mut c = cfg_ssh.borrow_mut();
            let new_enabled;
            if ui.get_ssh_enabled() {
                ssh::stop();
                new_enabled = false;
                eprintln!("[ssh] 已关闭");
            } else {
                match ssh::start(c.ssh_port, c.ssh_no_password, &c.ssh_password) {
                    Ok(()) => {
                        new_enabled = true;
                        eprintln!("[ssh] 已开启，端口 {}", c.ssh_port);
                    }
                    Err(e) => {
                        new_enabled = false;
                        eprintln!("[ssh] 启动失败: {e}");
                    }
                }
            }
            ui.set_ssh_enabled(new_enabled);
            c.ssh_enabled = new_enabled; // 持久化：打开设置时状态与实际一致
            let snapshot = c.clone();
            drop(c);
            if let Err(e) = settings::save(&snapshot) {
                eprintln!("[settings] save failed: {e}");
            }
            refresh_ssh_info(&ui, &snapshot);
            // 局部刷：开关反白 + 信息行
        });

        // SSH 免密切换
        let ui_weak = ui.as_weak();
        let cfg_nopass = cfg.clone();
        ui.on_ssh_no_password_toggle(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let mut c = cfg_nopass.borrow_mut();
            c.ssh_no_password = !c.ssh_no_password;
            let snapshot = c.clone();
            drop(c);
            ui.set_ssh_no_password(snapshot.ssh_no_password);
            if let Err(e) = settings::save(&snapshot) {
                eprintln!("[settings] save failed: {e}");
            }
            // 若 SSH 已开启，按新模式重启生效
            if snapshot.ssh_enabled {
                if let Err(e) = ssh::start(snapshot.ssh_port, snapshot.ssh_no_password, &snapshot.ssh_password) {
                    eprintln!("[ssh] 重启失败: {e}");
                }
            }
            refresh_ssh_info(&ui, &snapshot);
        });

        // Web 管理开关
        let ui_weak = ui.as_weak();
        let cfg_web = cfg.clone();
        ui.on_web_toggle(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let mut c = cfg_web.borrow_mut();
            if c.web_enabled {
                http::stop();
                c.web_enabled = false;
            } else {
                match http::start(c.web_port) {
                    Ok(()) => c.web_enabled = true,
                    Err(e) => {
                        c.web_enabled = false;
                        eprintln!("[web] 启动失败: {e}");
                    }
                }
            }
            let snapshot = c.clone();
            drop(c);
            if let Err(e) = settings::save(&snapshot) {
                eprintln!("[settings] save failed: {e}");
            }
            ui.set_web_enabled(snapshot.web_enabled);
            refresh_web_info(&ui, &snapshot);
            // 局部刷：开关反白 + 链接/二维码区域。Slint 会按脏区更新，与 SSH 开关一致不闪全屏。
        });
    }

    // ---------- 回调：刷新（天气 + 待办，整批变化走全刷） ----------
    {
        let ui_weak = ui.as_weak();
        let st = state.clone();
        let cfg_refresh = cfg.clone();
        ui.on_refresh_requested(move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let city = cfg_refresh.borrow().city.clone();
            ui.set_weather_city(city.clone().into());
            apply_weather(&ui, weather::fetch(&city));
            let (data, offline) = todo::fetch_with_status();
            apply_todos(&ui, &st, data, offline);
            // 局部刷：天气和待办各自区域标记脏区，PARTIAL 刷新即可
        });
    }

    // ---------- 回调：翻月 ----------
    for direction in [-1i32, 1i32] {
        let ui_weak = ui.as_weak();
        let st = state.clone();
        let cb = move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let mut s = st.borrow_mut();
            let (y, m) = if direction < 0 {
                if s.view_month == 1 { (s.view_year - 1, 12) } else { (s.view_year, s.view_month - 1) }
            } else if s.view_month == 12 {
                (s.view_year + 1, 1)
            } else {
                (s.view_year, s.view_month + 1)
            };
            s.view_year = y;
            s.view_month = m;
            let today = s.today;
            drop(s);
            apply_calendar(&ui, y, m, today);
            // 局部刷：只有日历网格区域变化，PARTIAL 刷新该区域
        };
        if direction < 0 { ui.on_prev_month(cb); } else { ui.on_next_month(cb); }
    }

    // ---------- 回调：待办翻页 ----------
    for direction in [-1i32, 1i32] {
        let ui_weak = ui.as_weak();
        let st = state.clone();
        let cb = move || {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let mut s = st.borrow_mut();
            let max_page = page_count(&s.todos).saturating_sub(1);
            if direction < 0 { s.page = s.page.saturating_sub(1); }
            else { s.page = (s.page + 1).min(max_page); }
            let page = s.page;
            let todos = s.todos.clone();
            drop(s);
            fill_todo_page(&ui, &todos, page);
            update_pager(&ui, &todos, page);
            // 局部刷：只有待办列表 + 页码区域变化
        };
        if direction < 0 { ui.on_todo_prev_page(cb); } else { ui.on_todo_next_page(cb); }
    }

    // ---------- 回调：勾选主项待办（记录完成日期时间） ----------
    {
        let ui_weak = ui.as_weak();
        let st = state.clone();
        ui.on_todo_toggled(move |global| {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let global = global as usize; // UI 直接传全局主项索引
            let mut s = st.borrow_mut();
            if global >= s.todos.len() { return; }
            let id = s.todos[global].id.clone();
            let new_done = !s.todos[global].done;
            // 勾选时记录当前日期时间；取消勾选时清空
            let done_at = if new_done { current_datetime() } else { String::new() };
            s.todos[global].done = new_done; // 乐观更新
            s.todos[global].done_at = done_at.clone();
            // 级联：主项勾选/取消时，所有子项同步（乐观更新，写盘由 set_done 完成）
            for sub in s.todos[global].subtasks.iter_mut() {
                sub.done = new_done;
                sub.done_at = done_at.clone();
            }
            let todos = s.todos.clone();
            let page = s.page;
            let total = todos.len();
            let done = todos.iter().filter(|t| t.done).count();
            drop(s);
            fill_todo_page(&ui, &todos, page);
            ui.set_todo_done_text(done.to_string().into());
            ui.set_todo_total_text(total.to_string().into());
            update_pager(&ui, &todos, page);
            if let Err(e) = todo::set_done(&id, new_done, &done_at) {
                eprintln!("[todo] writeback failed: {e}");
            }
        });
    }

    // ---------- 回调：勾选细项（各自记录完成日期时间） ----------
    {
        let ui_weak = ui.as_weak();
        let st = state.clone();
        ui.on_todo_sub_toggled(move |global, sub| {
            let Some(ui) = ui_weak.upgrade() else { return; };
            let (global, sub) = (global as usize, sub as usize);
            let mut s = st.borrow_mut();
            if global >= s.todos.len() { return; }
            // 先克隆两个 id，再取可变借用，避免同时持有不可变/可变借用
            let todo_id = s.todos[global].id.clone();
            let sub_id = s.todos[global].subtasks.get(sub).map(|x| x.id.clone()).unwrap_or_default();
            let Some(subtask) = s.todos[global].subtasks.get_mut(sub) else { return; };
            let new_done = !subtask.done;
            let done_at = if new_done { current_datetime() } else { String::new() };
            subtask.done = new_done; // 乐观更新
            subtask.done_at = done_at.clone();
            // 按子项完成情况重算主项状态（全完成→done；部分→未完成+半选态）
            todo::derive_parent(&mut s.todos[global]);
            let todos = s.todos.clone();
            let page = s.page;
            let total = todos.len();
            let done = todos.iter().filter(|t| t.done).count();
            drop(s);
            fill_todo_page(&ui, &todos, page);
            ui.set_todo_done_text(done.to_string().into());
            ui.set_todo_total_text(total.to_string().into());
            update_pager(&ui, &todos, page);
            if let Err(e) = todo::set_sub_done(&todo_id, &sub_id, new_done, &done_at) {
                eprintln!("[todo] subtask writeback failed: {e}");
            }
        });
    }

    // ---------- 主循环：按设定间隔刷新时钟/天气，跨天重建日历 ----------
    let mut last_check = Instant::now();
    // 唤醒检测：待机冻结时单调时钟也暂停，但墙钟继续走。
    // 对比墙钟与单调时钟的流逝差：若墙钟明显超前（>3s），说明刚经历过待机唤醒。
    // 这比 lipc outOfScreenSaver 事件可靠——后者在进程冻结期间丢失。
    let mut wake_wall = SystemTime::now();
    let mut wake_mono = Instant::now();
    let mut last_ymd = state.borrow().today;
    // 上次刷新时刻
    let mut last_clock = Instant::now();
    let mut last_weather = Instant::now() - Duration::from_secs(86400); // 启动时已拉过一次
    // weather_req/weather_busy/weather_force 已在回调注册前创建（见 main 开头）
    // 读取配置（设置弹窗会更新它）
    let cfg = cfg.clone();
    // 初始电源状态 + 电量
    ui.set_power_state_text(power::label(power::query()).into());
    apply_battery(&ui);
    // 触摸标志：用户触摸即唤醒设备，此时刷新电源状态与电量显示
    let touch_flag = gui.touch_flag();
    // 唤醒句柄：天气后台线程完成后唤醒 poll 主循环，避免结果滞留到下一个 tick
    let waker = gui.waker();
    // on_standby 回调用的 weak 引用（ui 会被 move 进 update 闭包）
    let standby_ui_weak = ui.as_weak();
    gui.run(
        move || -> Option<Instant> {
        // ---- 待机唤醒检测（墙钟 - 单调时钟差）----
        // 待机冻结：单调时钟暂停、墙钟继续。唤醒后最后一轮记录的墙钟与现在相差
        // 几分钟到几小时，而单调时钟几乎没走。差值 >3s 即判定经历过待机，
        // 立即整窗全刷覆盖系统画的"正在唤醒..."横幅。检测与 5s tick 解耦。
        {
            let now_wall = SystemTime::now();
            let now_mono = Instant::now();
            let wall_elapsed = now_wall.duration_since(wake_wall)
                .map(|d| d.as_secs_f64()).unwrap_or(0.0);
            let mono_elapsed = now_mono.duration_since(wake_mono).as_secs_f64();
            if (wall_elapsed - mono_elapsed).max(0.0) > 3.0 {
                request_full_refresh();
                eprintln!("[wake] 检测到待机唤醒（墙钟 {wall_elapsed:.0}s / 单调 {mono_elapsed:.0}s），整窗全刷");
            }
            wake_wall = now_wall;
            wake_mono = now_mono;
        }
        if touch_flag.get() {
            touch_flag.set(false);
            apply_power_state(&ui);
            apply_battery(&ui);
        }
        // 调试钩子：SHOW_LIGHT_POPUP=1 时，启动 3 秒后自动弹框（避开启动瞬间的残留触摸）
        if SHOW_POPUP_AFTER.with(|t| t.get().is_some())
            && !ui.get_light_popup_open()
            && SHOW_POPUP_AT.with(|t| t.get().map(|v| v.elapsed() >= Duration::from_secs(3)).unwrap_or(false))
        {
            ui.set_light_popup_open(true);
            SHOW_POPUP_AFTER.with(|t| t.set(None));
            request_full_refresh();
            eprintln!("[debug] SHOW_LIGHT_POPUP 自动弹出");
        }
        // 调试钩子：SHOW_ABOUT=1 时，启动 3 秒后自动打开关于对话框
        if SHOW_ABOUT_AFTER.with(|t| t.get().is_some())
            && !ui.get_about_open()
            && SHOW_ABOUT_AT.with(|t| t.get().map(|v| v.elapsed() >= Duration::from_secs(3)).unwrap_or(false))
        {
            ui.set_about_model(device_model().into());
            ui.set_about_system(system_kernel().into());
            ui.set_about_firmware(firmware_version().into());
            ui.set_about_build_date(env!("BUILD_DATE").into());
            ui.set_about_version(env!("APP_VERSION_DISPLAY").into());
            ui.set_about_open(true);
            SHOW_ABOUT_AFTER.with(|t| t.set(None));
            request_full_refresh();
            eprintln!("[debug] SHOW_ABOUT 自动打开");
        }
        // 调试钩子：SHOW_SETTINGS=1 → 启动 3 秒后自动打开设置弹窗（抓屏验证布局）
        if SHOW_SETTINGS_AFTER.with(|t| t.get().is_some())
            && !ui.get_settings_open()
            && SHOW_SETTINGS_AT.with(|t| t.get().map(|v| v.elapsed() >= Duration::from_secs(3)).unwrap_or(false))
        {
            // 与 on_settings_requested 一致：先按实际进程状态刷新开关，再打开，
            // 否则截图里的 SSH/Web 开关会停留在初始默认值（与实际不符）。
            {
                let mut c = cfg.borrow_mut();
                ui.set_clock_interval(c.clock_interval_secs as i32);
                ui.set_weather_interval(c.weather_interval_secs as i32);
                let ssh_running = ssh::is_running();
                ui.set_ssh_enabled(ssh_running);
                c.ssh_enabled = ssh_running;
                ui.set_ssh_no_password(c.ssh_no_password);
                refresh_ssh_info(&ui, &c);
                let web_running = http::is_running();
                ui.set_web_enabled(web_running);
                c.web_enabled = web_running;
                refresh_web_info(&ui, &c);
            }
            ui.set_settings_open(true);
            SHOW_SETTINGS_AFTER.with(|t| t.set(None));
            request_full_refresh();
            eprintln!("[debug] SHOW_SETTINGS 自动打开");
        }
        // 调试钩子：SHOW_CITY_PANEL=1 → 启动 3 秒后打开设置 + 城市选择面板
        if SHOW_CITY_PANEL_AFTER.with(|t| t.get().is_some())
            && !ui.get_city_panel_open()
            && SHOW_CITY_PANEL_AT.with(|t| t.get().map(|v| v.elapsed() >= Duration::from_secs(3)).unwrap_or(false))
        {
            ui.set_settings_open(true);
            ui.set_city_panel_open(true);
            SHOW_CITY_PANEL_AFTER.with(|t| t.set(None));
            request_full_refresh();
            eprintln!("[debug] SHOW_CITY_PANEL 自动打开");
        }
        if last_check.elapsed() >= Duration::from_secs(5) {
            last_check = Instant::now();

            // 电源状态：每 5 秒轮询一次（不再只在触摸时查）。
            // 待机(screenSaver)期间进程被冻结无法刷新，但唤醒恢复后的第一个 tick
            // 就能把左下角从「运行中」切到正确状态，让用户看出设备刚经历过待机。
            apply_power_state(&ui);

            // Web 管理页可能改了 settings.json 的 city（独立 webserver 进程写的）。
            // 每 5 秒对比磁盘与内存，不一致则同步 UI 并强制重新拉天气。
            {
                let disk_city = settings::load().city;
                let mut c = cfg.borrow_mut();
                if c.city != disk_city {
                    c.city = disk_city.clone();
                    ui.set_weather_city(disk_city.clone().into());
                    *weather_force.lock().unwrap_or_else(|e| e.into_inner()) = true;
                    eprintln!("[city] 检测到 Web 端改动城市: {disk_city}");
                }
            }

            let (clock_iv, weather_iv) = {
                let c = cfg.borrow();
                (c.clock_interval_secs, c.weather_interval_secs)
            };

            // 时钟：按设定间隔刷新（间隔越长，墨水屏刷新越少）
            if last_clock.elapsed() >= Duration::from_secs(clock_iv as u64) {
                last_clock = Instant::now();
                apply_clock(&ui);
                let ymd = local_ymd();
                if ymd != last_ymd {
                    last_ymd = ymd;
                    state.borrow_mut().today = ymd;
                    state.borrow_mut().view_year = ymd.0;
                    state.borrow_mut().view_month = ymd.1;
                    apply_date(&ui);
                    apply_calendar(&ui, ymd.0, ymd.1, ymd);
                    // 局部刷：日期 + 日历区域变化
                }
            }

            // 天气：到点、或城市刚切换（force 标志）则起后台线程拉取（不阻塞触摸）
            let forced = {
                let mut f = weather_force.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(&mut *f, false)
            };
            let busy_now = *weather_busy.lock().unwrap_or_else(|e| e.into_inner());
            if (forced || last_weather.elapsed() >= Duration::from_secs(weather_iv as u64)) && !busy_now {
                last_weather = Instant::now();
                *weather_busy.lock().unwrap_or_else(|e| e.into_inner()) = true;
                let req = weather_req.clone();
                let busy = weather_busy.clone();
                let thread_waker = waker.clone();
                let city = cfg.borrow().city.clone();
                std::thread::spawn(move || {
                    let result = weather::fetch(&city);
                    *req.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
                    *busy.lock().unwrap_or_else(|e| e.into_inner()) = false;
                    // 唤醒主循环立即取回结果（否则要等下一个 5 秒 tick 才刷新天气）
                    thread_waker.wake();
                });
            }
            // 取回后台拉到的天气结果
            let fetched = weather_req.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(result) = fetched {
                apply_weather(&ui, result);
                // 局部刷：只有天气图标 + 文字区域变化
            }
        }
        // 下次必须醒来的时刻：5s 周期任务 + 1s 兜底唤醒。
        // 1s 兜底用于待机唤醒检测：待机冻结时单调时钟暂停，唤醒后 5s deadline
        // 可能还没到，横幅会残留；每秒醒一次可在 1s 内检测到墙钟跳变并全刷。
        // 开销极小（仅两次时钟读取），周期任务仍由 last_check 控制不会多做。
        let next_periodic = last_check + Duration::from_secs(5);
        let next_wake_probe = Instant::now() + Duration::from_secs(1);
        Some(next_periodic.min(next_wake_probe))
        },
        // 待机抢画完成后的回调：把 Slint 的 power_state_text 同步为「已休眠」，
        // 使 Slint 内部状态与 fb 上直接画的字模一致（后续任何重绘都画「已休眠」）。
        // 不要在这里 request_full_refresh——字模已局部刷过，全刷反而多闪一次。
        move || {
            if let Some(ui) = standby_ui_weak.upgrade() {
                ui.set_power_state_text("已休眠".into());
            }
        },
    );
}

// ==================== 电源状态 ====================

/// 查询 powerd 状态并更新左下角标识（局部刷）。
/// 识别 active / screenSaver / suspended 三种状态。
fn apply_power_state(ui: &App) {
    let state = power::query();
    let txt = power::label(state).into();
    if ui.get_power_state_text() != txt {
        ui.set_power_state_text(txt);
        // 局部刷：只有左下角状态文字区域变化
        eprintln!("[power] state -> {:?}", state);
    }
}

/// 读取电量并更新右上角电池显示（局部刷）。
fn apply_battery(ui: &App) {
    let b = battery::read();
    if b.percent != ui.get_dev_battery_percent() {
        ui.set_dev_battery_percent(b.percent);
        ui.set_dev_battery_charging(b.state == battery::ChargeState::Charging);
        // 局部刷：只有右上角电池区域变化
    }
}

// ==================== 关于信息 ====================

/// 机型：读 /proc/device-tree/model，映射为友好名称。
/// 实测 Kindle 2022 = "MT8110 Bellatrix device"，Oasis 3 = "Lab126 i.MX7 Board"。
fn device_model() -> String {
    let bytes = std::fs::read("/proc/device-tree/model").unwrap_or_default();
    let raw = String::from_utf8_lossy(&bytes);
    let raw = raw.split('\0').next().unwrap_or("").trim().to_string();
    if raw.contains("Bellatrix") || raw.contains("MT8110") {
        "Kindle 2022（第 11 代）".to_string()
    } else if raw.contains("i.MX7") {
        "Kindle Oasis 3".to_string()
    } else if raw.is_empty() {
        "Kindle".to_string()
    } else {
        raw
    }
}

/// 系统：内核版本（uname -r）。
fn system_kernel() -> String {
    let out = std::process::Command::new("uname").arg("-r").output();
    match out {
        Ok(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if s.is_empty() { "Linux".to_string() } else { format!("Linux {s}") }
        }
        _ => "Linux".to_string(),
    }
}

/// 固件版本：/etc/prettyversion.txt（如 "Kindle 5.19.2.0.1"，去掉 ~~otaVersion~~ 占位符）。
fn firmware_version() -> String {
    std::fs::read_to_string("/etc/prettyversion.txt")
        .map(|s| s.replace("(~~otaVersion~~)", "").trim().to_string())
        .unwrap_or_default()
}

/// 当前日期时间（"YYYY-MM-DD HH:MM"），用于记录待办/细项完成时间。
/// 用 date 命令而非 localtime（规避交叉编译后的 TZ 问题）。
fn current_datetime() -> String {
    let out = std::process::Command::new("date")
        .arg("+%Y-%m-%d %H:%M")
        .output();
    if let Ok(o) = out {
        let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    // 兜底：用已有的年月日 + 时分拼接
    let (y, m, d) = local_ymd();
    let (hh, mm) = local_hhmm();
    format!("{:04}-{:02}-{:02} {:02}:{:02}", y, m, d, hh, mm)
}

// ==================== 时间 / 日期 ====================

fn local_hhmm() -> (i32, i32) {
    let out = std::process::Command::new("date").arg("+%H:%M").output();
    if let Ok(o) = out {
        let s = String::from_utf8_lossy(&o.stdout);
        let mut it = s.trim().split(':');
        let h = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        let m = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        return (h, m);
    }
    (0, 0)
}

fn local_ymd() -> (i32, u32, u32) {
    let out = std::process::Command::new("date").arg("+%Y-%m-%d").output();
    if let Ok(o) = out {
        let s = String::from_utf8_lossy(&o.stdout);
        let mut it = s.trim().split('-');
        let y = it.next().and_then(|x| x.parse().ok()).unwrap_or(1970);
        let m = it.next().and_then(|x| x.parse().ok()).unwrap_or(1);
        let d = it.next().and_then(|x| x.parse().ok()).unwrap_or(1);
        return (y, m, d);
    }
    (1970, 1, 1)
}

fn next_clock_color() -> slint::Color {
    static TICK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let t = TICK.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if t % 2 == 0 { slint::Color::from_rgb_u8(0, 0, 0) } else { slint::Color::from_rgb_u8(0, 0, 1) }
}

fn apply_clock(ui: &App) {
    let (h, m) = local_hhmm();
    let h12 = match h % 12 { 0 => 12, n => n };
    let hs = format!("{:02}", h12);
    let ms = format!("{:02}", m);

    // 冒号居中：思源黑体 132px 下数字等宽（advance 75.2px）、冒号墨迹基本居中。
    // 旧 STHeiti 的 "1" 右侧留白高达 29px、冒号字形偏右，故拆三段并按墨迹边缘重定位；
    // 思源黑体更规整，但保留同一套「小时末位墨迹右缘 + 分钟首位墨迹左缘」中点算法，仍精确居中。
    const INK_L: [i32; 10] = [6, 11, 5, 4, 3, 4, 7, 7, 6, 6];
    const INK_R: [i32; 10] = [6, 8, 7, 7, 4, 7, 6, 6, 6, 7];
    let d = |b: u8| -> usize { (b.saturating_sub(b'0') as usize).min(9) };
    let h_last = d(*hs.as_bytes().last().unwrap_or(&b'0'));
    let m_first = d(*ms.as_bytes().first().unwrap_or(&b'0'));
    let hour_ink_right = 298 - INK_R[h_last]; // 小时框 right 对齐到 298
    let min_ink_left = 334 + INK_L[m_first];  // 分钟框 left 对齐到 334
    let desired_center = (hour_ink_right + min_ink_left) as f32 / 2.0;
    // 冒号字形墨迹中心相对其 x 约 +18px（36px 框 center + 思源黑体冒号 ink 中心 19.7px、advance 39.3px）
    let colon_offset = desired_center - 18.0 - 298.0;
    ui.set_colon_offset(colon_offset);

    ui.set_clock_h(hs.into());
    ui.set_clock_m(ms.into());
    ui.set_ampm(if h < 12 { "上午".into() } else { "下午".into() });
    ui.set_clock_color(next_clock_color().into());
}

fn apply_date(ui: &App) {
    let (y, m, d) = local_ymd();
    ui.set_date_text(format!("{}年{}月{}日", y, m, d).into());
    let wd = calendar::weekday(y, m, d) as usize;
    ui.set_weekday_text(WEEKDAYS[wd].into());
}

// ==================== 天气 ====================

thread_local! {
    static ICON_CACHE: RefCell<HashMap<String, slint::Image>> = RefCell::new(HashMap::new());
}

fn load_icon(name: &str) -> slint::Image {
    ICON_CACHE.with(|cache| {
        let mut c = cache.borrow_mut();
        if let Some(img) = c.get(name) { return img.clone(); }
        let path = format!("/mnt/us/myCalendar/icons/{name}.png");
        let img = slint::Image::load_from_path(std::path::Path::new(&path)).unwrap_or_default();
        c.insert(name.to_string(), img.clone());
        img
    })
}

fn apply_weather(ui: &App, result: Result<Weather, String>) {
    match result {
        Ok(w) => {
            eprintln!("[weather] {} {}℃ {}", w.city, w.temp_c, w.desc);
            ui.set_city(w.city);
            ui.set_weather_brief(format!("{}℃ {}", w.temp_c, w.desc).into());
            ui.set_weather_symbol(load_icon(&w.icon));
        }
        Err(e) => {
            eprintln!("[weather] fetch error: {e}");
            ui.set_weather_brief("获取失败".into());
        }
    }
}

// ==================== 万年历 ====================

fn apply_calendar(ui: &App, y: i32, m: u32, today: (i32, u32, u32)) {
    let view = calendar::build_month(y, m, today, lunar::day_label);
    let title = view.title.clone();
    let cells = view
        .cells
        .into_iter()
        .map(|c| CalendarCell {
            day: c.day.into(),
            lunar: c.lunar.into(),
            in_month: c.in_month,
            is_today: c.is_today,
        })
        .collect::<Vec<_>>();
    let count = cells.len();
    ui.set_calendar_title(title.clone().into());
    ui.set_calendar_cells(ModelRc::from(Rc::new(VecModel::from(cells))));
    eprintln!("[calendar] {} ({} cells)", title, count);
}

// ==================== 待办 ====================

fn strike_width(text: &str) -> f32 {
    // 中文按 36px、ASCII 按约 20px 估算
    text.chars().map(|c| if c.is_ascii() { 20.0 } else { 36.0 }).sum()
}

fn fill_todo_page(ui: &App, todos: &[todo::Todo], page: usize) {
    let pages = build_pages(todos);
    let Some(rows) = pages.get(page) else {
        ui.set_todo_items(ModelRc::from(Rc::new(VecModel::from(Vec::<TodoItem>::new()))));
        return;
    };
    // 逐行累加页内 y 偏移；主项行高 72，细项行高 48（与 main.slint 一致）
    let mut y = 0.0f32;
    let page_items = rows
        .iter()
        .map(|r| {
            let h = if r.is_main { MAIN_ROW_H } else { SUB_ROW_H };
            let row_y = y;
            y += h;
            // 待办文字与删除线同字号，宽度估算共用一个值
            let w = strike_width(&r.text);
            // 主项半选态：从全局 todos 按「部分子项完成」判定
            let partial = if r.is_main {
                todos.get(r.todo_index).map(|t| todo::is_partial(t)).unwrap_or(false)
            } else { false };
            TodoItem {
                id: r.todo_index.to_string().into(),
                text: r.text.clone().into(),
                done: r.done,
                partial,
                strike_width: w,
                done_at: r.done_at.clone().into(),
                kind: if r.is_main { 0 } else { 1 },
                todo_index: r.todo_index as i32,
                sub_index: r.sub_index,
                mark: r.mark.clone().into(),
                row_y: row_y,
            }
        })
        .collect::<Vec<_>>();
    ui.set_todo_items(ModelRc::from(Rc::new(VecModel::from(page_items))));
}

/// 页总数（按高度预算切分后的页数）
fn page_count(todos: &[todo::Todo]) -> usize {
    build_pages(todos).len().max(1)
}

fn apply_todos(ui: &App, state: &Rc<RefCell<State>>, data: Option<TodoData>, offline: bool) {
    let mut s = state.borrow_mut();
    match data {
        Some(d) => {
            s.todos = d.todos;
            s.page = 0;
            let total = s.todos.len();
            let done = s.todos.iter().filter(|t| t.done).count();
            let todos = s.todos.clone();
            drop(s);
            ui.set_todo_total_text(total.to_string().into());
            ui.set_todo_done_text(done.to_string().into());
            fill_todo_page(ui, &todos, 0);
            if offline {
                ui.set_todo_page_text("离线".into());
                ui.set_todo_has_prev(false);
                ui.set_todo_has_next(false);
            } else {
                update_pager(ui, &todos, 0);
            }
        }
        None => {
            drop(s);
            ui.set_todo_total_text("0".into());
            ui.set_todo_done_text("0".into());
            ui.set_todo_page_text("离线".into());
            ui.set_todo_has_prev(false);
            ui.set_todo_has_next(false);
        }
    }
}

fn update_pager(ui: &App, todos: &[todo::Todo], page: usize) {
    let pages = page_count(todos);
    ui.set_todo_page_text(if pages > 1 {
        format!("{}/{}", page + 1, pages).into()
    } else {
        "".into()
    });
    ui.set_todo_has_prev(pages > 1 && page > 0);
    ui.set_todo_has_next(pages > 1 && page + 1 < pages);
}

/// 刷新 SSH 信息显示（IP / 端口 / 密码）。
fn refresh_ssh_info(ui: &App, c: &Settings) {
    ui.set_ssh_ip(ssh::local_ip().into());
    ui.set_ssh_port(c.ssh_port.to_string().into());
    ui.set_ssh_password(c.ssh_password.clone().into());
}

/// 刷新 Web 链接与二维码。
fn refresh_web_info(ui: &App, c: &Settings) {
    if c.web_enabled {
        let url = format!("http://{}:{}/web", ssh::local_ip(), c.web_port);
        ui.set_web_url(url.clone().into());
        ui.set_qr_image(make_qr_image(&url));
    } else {
        ui.set_web_url("".into());
        ui.set_qr_image(slint::Image::default());
    }
}

/// 生成二维码图片（写临时 PNG 再加载，失败返回空图）。
fn make_qr_image(url: &str) -> slint::Image {
    if let Some((n, bits)) = qr::encode(url) {
        let scale = (240 / n).max(2);
        if let Some(png) = qr::to_png(n, &bits, scale) {
            let path = "/tmp/mycal_qr.png";
            if std::fs::write(path, &png).is_ok() {
                if let Ok(img) = slint::Image::load_from_path(std::path::Path::new(path)) {
                    return img;
                }
            }
        }
    }
    slint::Image::default()
}
