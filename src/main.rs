//! ds-pet：跨平台桌宠（纯 Rust，winit 0.30 + wgpu 渲染帧序列）
//!
//! 架构：数据（`Library`/状态机）与窗口分离，`Library` 全局共享、多窗引用同一份解码缓存。

#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod agent_link;
mod anim;
mod assets;
mod audio;
mod autostart;
mod balance;
mod bubble;
mod bubble_window;
mod character;
mod chat;
mod chat_window;
mod chime;
mod config;
mod custom_menu;
mod divination;
mod explain;
mod festival;
mod http;
mod input;
mod library;
mod logging;
mod pet_settings;
mod physics;
mod platform;
mod positions;
mod render;
mod schedule;
mod screen;
mod secrets;
mod selftalk;
mod text;
mod todo;
mod topmost;
mod tray;
mod tts;
mod updates;
mod weather;
mod window;

use std::sync::Arc;
use std::time::{Duration, Instant};

use library::{ClipFrames, ClipId, Library};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::WindowId;

use crate::window::{MAX_PETS, PetWindow, WindowRequest};

/// 事件循环的自定义事件（经 proxy 转发，来源是后台解码线程和宠物窗口）
pub enum UserEvent {
    ClipLoaded(ClipId, Arc<ClipFrames>),
    SpawnPet {
        at: Option<(f64, f64)>,
    },
    /// 触发播放一个 events 类片段，参数为类名或「类/子分类」
    TriggerClip(String),
    /// 对右键菜单目标宠物触发黄金回旋
    SpinPet,
    /// 宠物说了一句话；有对应动画的同时播放
    SelfTalk {
        pet_id: WindowId,
        line: String,
        clip_name: Option<String>,
    },
    /// 宠物展示一张配图
    SelfTalkImage {
        pet_id: WindowId,
        png: Vec<u8>,
    },
    /// 宠物吃掉了一个拖进来的文件
    PetAte {
        pet_id: WindowId,
        line: String,
        path: std::path::PathBuf,
    },
    /// 一次看屏幕的结果；`Err` 带失败原因。`manual` 为真是用户点了菜单
    ScreenLooked {
        task: screen::Task,
        result: Result<String, String>,
    },
    /// 后台线程从某个 Agent 的事件文件里读到了一个事件
    AgentEvent {
        key: String,
        name: String,
        event: agent_link::Event,
    },
    /// 吃掉的文件讲解出来了；`Err` 带失败原因
    FileExplained {
        file_name: String,
        result: Result<String, String>,
    },
    ExitApp,
    /// 启动时从系统钥匙串读到了两个 API Key（没设过是 `None`）。读钥匙串可能要等用户在系统弹窗里点允许，所以放在后台线程做
    KeysLoaded {
        deepseek: Option<String>,
        ai: Option<String>,
    },
    /// AI 对话的回复到了一段；`request` 用来认领是哪一次请求的回复，窗口关了或换了请求之后的迟到片段直接丢弃
    ChatDelta {
        request: u64,
        text: String,
    },
    /// 一次 AI 对话请求结束了，`Err` 带失败原因
    ChatDone {
        request: u64,
        result: Result<(), String>,
    },
    /// 一次余额查询有了结果；`manual` 为真表示是用户点了菜单触发的
    BalanceChecked {
        manual: bool,
        /// `Ok(None)` 表示接口说账户不可用
        result: Result<Option<f64>, String>,
    },
    /// 一次天气查询有了结果；`manual` 为真表示是用户点了菜单触发的
    WeatherChecked {
        manual: bool,
        result: Result<(String, weather::Weather), String>,
    },
    /// 一次更新检查有了结果；`manual` 为真表示是用户点了菜单触发的
    UpdateChecked {
        manual: bool,
        result: Result<updates::Latest, String>,
    },
}

/// 等待目标显示器上线的恢复任务
struct PendingRestore {
    pet: WindowId,
    pos: positions::PetPos,
}

struct App {
    lib: Arc<Library>,
    /// 可用角色（内置 + 外部目录）
    characters: Vec<CharacterEntry>,
    /// 当前角色 id（config `character`，默认是内置角色）
    current_character: String,
    /// 全部桌宠当前是否隐藏；隐藏时不播动画、不算物理
    pets_hidden: bool,
    /// 每个 Agent 上一次的状态，用来判断状态有没有变
    agent_states: std::collections::HashMap<String, agent_link::State>,
    /// 全屏自动隐藏的上次检测时刻（2 秒轮询一次）
    fullscreen_check_at: Instant,
    /// 置顶看门狗的上次检查时刻；启动后第一轮主循环即检查
    topmost_check_at: Option<Instant>,
    /// 当前显示的气泡窗口（一次最多一个；后续消息进队列排队）
    bubble: Option<crate::bubble_window::BubbleWindow>,
    /// 气泡消息队列，每条带上来源宠物的窗口 id，展示时据此定位
    bubble_queue: crate::bubble::BubbleQueue<(WindowId, crate::bubble::BubbleContent)>,
    gpu: Arc<render::Gpu>,
    proxy: EventLoopProxy<UserEvent>,
    pets: Vec<PetWindow>,
    /// 每只宠物各自的设置（与 `pets` 按下标一一对应）
    pet_settings: Vec<pet_settings::PetSettings>,
    /// 上次存档里每只宠物的设置，新增时按先后逐只取用
    saved_settings: std::collections::VecDeque<pet_settings::PetSettings>,
    /// 碰撞世界（`pets` 与 `physics.pets` 按下标一一对应）
    physics: physics::World,
    last_phys_at: Instant,
    /// 启动时待恢复的存档位置，按顺序取用
    restore_queue: std::collections::VecDeque<positions::PetPos>,
    /// 目标显示器还没上线的宠物；它们暂时落在主屏，临时坐标不写入存档
    pending_restore: Vec<PendingRestore>,
    /// 上次写入存档的序列化结果；内容没变就不重写
    last_saved_positions: String,
    /// 配置里的待办，到点的那些会被提醒
    todos: Vec<todo::Todo>,
    /// 定时功能上一次检查的时刻；为 `None` 表示启动后还没检查过，第一次检查只记时刻不触发
    last_tick: Option<jiff::ZonedDateTime>,
    /// 节日祝福的计时器，每天早上九点看一眼今天是不是节日
    festival_timer: schedule::Timer,
    /// config `custom_festivals` 里的自定义节日
    custom_festivals: Vec<festival::Festival>,
    /// 整点报时的计时器
    chime_timer: schedule::Timer,
    /// 每天早上报天气的计时器
    weather_timer: schedule::Timer,
    /// 上次自动检查更新的时刻；启动后第一轮主循环就查
    last_update_check: Option<Instant>,
    /// 是否有一次更新检查还在后台进行
    update_in_flight: bool,
    /// `DeepSeek` 的 API Key，来自系统钥匙串；没设过、或还没读回来时是 `None`
    deepseek_key: Option<String>,
    /// AI 对话用的 API Key，同样来自系统钥匙串
    ai_key: Option<String>,
    /// 打开着的对话窗口；同一时间最多一个
    chat: Option<crate::chat_window::ChatWindow>,
    /// 最近一次发出去的对话请求的编号，用来丢弃迟到的回复片段
    chat_request: u64,
    /// 上次主动看屏幕的时刻；config `screen_watch_minutes` 大于 0 才会再去看
    screen_watch_at: Option<Instant>,
    /// 上次自动查余额的时刻；启动后第一轮主循环就查
    balance_check_at: Option<Instant>,
    last_pos_check: Instant,
    // muda::Menu 非 Send/Sync，用 Rc 即可（仅主线程使用）
    ctx_menu: std::rc::Rc<muda::Menu>,
    #[allow(dead_code)] // 托盘句柄需保活
    tray: Option<tray_icon::TrayIcon>,
    /// 右键菜单弹出的目标窗口（「关闭这只」用）
    menu_target: Option<WindowId>,
    spawned_initial: bool,
    /// idle 片段 id（ClipLoaded 到达时比对）
    idle_clip: Option<ClipId>,
    /// 常驻的 idle `ClipFrames`（持强引用防驱逐，避免每次回待机重新解码）
    idle_frames: Option<Arc<ClipFrames>>,
}

/// 常规唤醒周期：穿透轮询 + 菜单事件兜底（30Hz）
const POLL_TICK: Duration = Duration::from_millis(33);
/// 对话窗口开着时的唤醒周期：够光标闪烁用
const CHAT_TICK: Duration = Duration::from_millis(200);
/// 高频唤醒：拖拽 / 惯性滑行期间（60Hz）
const FAST_TICK: Duration = Duration::from_millis(16);

/// 菜单项 ID
const MENU_NEW: &str = "app.new";
const MENU_CLOSE: &str = "pet.close";
const MENU_LOGS: &str = "app.openlogs";
const MENU_EXIT: &str = "app.exit";
const MENU_AUTOSTART: &str = "app.autostart";
/// 触发片段的菜单项 ID 前缀，后面接类名或「类/子分类」
const MENU_ANIM_PREFIX: &str = "app.anim.";
/// 角色切换菜单项 ID 前缀，后面接角色 id
const MENU_CHAR_PREFIX: &str = "app.char.";
/// 黄金回旋菜单项
const MENU_SPIN: &str = "app.spin";
/// 每日一签菜单项
const MENU_DIVINATION: &str = "app.divination";
/// 检查更新菜单项
const MENU_UPDATE: &str = "app.update";
/// 今天天气菜单项
const MENU_WEATHER: &str = "app.weather";
/// 查询余额菜单项
const MENU_BALANCE: &str = "app.balance";
/// AI 对话菜单项
const MENU_CHAT: &str = "app.chat";
/// 屏幕工具子菜单的菜单项 ID 前缀，后面接任务名
const MENU_SCREEN_PREFIX: &str = "app.screen.";
/// 设置菜单项 ID 前缀。开关项在它后面只接设置名；其余设置项接「设置名.值」，值是整数，免得 ID 里出现小数点
const MENU_SET_PREFIX: &str = "app.set.";
/// 自定义的命令：后面跟它在 config 列表里的下标
const MENU_COMMAND_PREFIX: &str = "app.cmd.";
/// Agent 事件文件的轮询间隔
const AGENT_POLL_INTERVAL: Duration = Duration::from_millis(1500);
/// 「Agent 联动」里某个 Agent 的开关，后面跟它的 key
const MENU_AGENT_PREFIX: &str = "app.agent.";
/// 宠物身上右键菜单的「设置」：只改被右键的那一只
const MENU_PET_SET_PREFIX: &str = "pet.set.";
/// 隐藏/显示桌宠菜单项
const MENU_HIDE: &str = "app.hide";

/// 菜单项定义（纯数据，加菜单项就是往表里加一行）；muda 菜单构建必须在主线程
#[allow(dead_code)]
enum MenuItemDef {
    /// 普通项
    Item { id: String, label: String },
    /// 勾选项（设置开关用）
    Check {
        id: String,
        label: String,
        checked: bool,
    },
    /// 子菜单（树）
    Submenu {
        label: String,
        children: Vec<MenuItemDef>,
    },
}

fn item(id: &str, label: &str) -> MenuItemDef {
    MenuItemDef::Item {
        id: id.to_string(),
        label: label.to_string(),
    }
}

fn check(id: &str, label: &str, checked: bool) -> MenuItemDef {
    MenuItemDef::Check {
        id: id.to_string(),
        label: label.to_string(),
        checked,
    }
}

/// 把去掉前缀的设置项 ID 拆成设置名和值：开关项只有设置名，如 `lock`，此时值是空串；其余设置项是「设置名.值」，如 `opacity.80`
fn split_setting_id(id: &str) -> (&str, &str) {
    id.split_once('.').unwrap_or((id, ""))
}

/// 右键菜单；events 类有子分类时，追加「动画」子菜单逐项触发
fn context_menu_defs(
    subs: &[String],
    autostart_on: bool,
    chars: &[CharacterEntry],
    current: &str,
    settings: &SettingsSnapshot,
) -> Vec<MenuItemDef> {
    let mut defs = base_context_defs(autostart_on, settings);
    append_character_submenu(&mut defs, chars, current);
    if !subs.is_empty() {
        let children = subs
            .iter()
            .map(|s| item(&format!("{MENU_ANIM_PREFIX}events/{s}"), s))
            .collect();
        defs.insert(
            2,
            MenuItemDef::Submenu {
                label: "动画".to_string(),
                children,
            },
        );
    }
    defs
}

fn base_context_defs(autostart_on: bool, settings: &SettingsSnapshot) -> Vec<MenuItemDef> {
    let mut defs = vec![
        item(MENU_NEW, "新增一只"),
        item(MENU_HIDE, "隐藏桌宠"),
        item(MENU_CLOSE, "关闭这只"),
        item(MENU_SPIN, "黄金回旋"),
        item(MENU_DIVINATION, "每日一签"),
        item(MENU_LOGS, "打开日志文件夹"),
        item(MENU_UPDATE, "检查更新"),
        item(MENU_WEATHER, "今天天气"),
        item(MENU_BALANCE, "查询余额"),
        item(MENU_CHAT, "AI 对话"),
        screen_tools_submenu(),
        check(MENU_AUTOSTART, "开机自启", autostart_on),
        settings_submenu(MENU_PET_SET_PREFIX, settings),
        item(MENU_EXIT, "退出"),
    ];
    insert_custom_commands(&mut defs);
    defs.extend(agent_link_submenu());
    defs
}

/// 自定义命令列在「设置」与「退出」之间
fn insert_custom_commands(defs: &mut Vec<MenuItemDef>) {
    let at = defs.len().saturating_sub(1);
    defs.splice(at..at, custom_menu::menu_items());
}

/// 设置菜单需要的配置快照（构造保持纯函数，便于单测）
#[allow(clippy::struct_excessive_bools)] // 菜单快照：每个开关一项，字段多而直白
struct SettingsSnapshot {
    opacity: f64,
    speed: f64,
    lock: bool,
    shift_only: bool,
    power_on: bool,
    sound_on: bool,
    volume: i64,
    tts_on: bool,
    idle_level: usize,
    click_talk_on: bool,
    click_chance_level: usize,
    image_chance_level: usize,
    image_scale_level: usize,
    throw_level: usize,
    todo_on: bool,
    festival_on: bool,
    chime_on: bool,
    weather_on: bool,
    explain_on: bool,
}

impl SettingsSnapshot {
    /// 从 config 读取当前值
    fn from_config() -> Self {
        Self {
            opacity: config::get_f64("opacity").map_or(1.0, config::clamp_opacity),
            speed: config::get_f64("playback_speed").unwrap_or(1.0),
            lock: config::get_bool("lock_position").unwrap_or(false),
            shift_only: config::get_bool("shift_drag_only").unwrap_or(false),
            power_on: config::get_i64("power_saving_idle_secs").unwrap_or(0) > 0,
            sound_on: config::get_bool("click_sound_enabled").unwrap_or(true),
            volume: config::get_i64("click_sound_volume").unwrap_or(70),
            tts_on: config::get_bool("tts_enabled").unwrap_or(false),
            idle_level: config::nearest_level(
                &selftalk::IDLE_TALK_LEVELS.map(|(_, _, max)| max),
                config::get_f64("self_talk_max_secs").unwrap_or(selftalk::SELF_TALK_MAX_SECS),
            ),
            click_talk_on: config::get_bool("self_talk_on_click").unwrap_or(true),
            click_chance_level: config::nearest_level(
                &selftalk::CLICK_TALK_CHANCES.map(|(_, v)| v),
                config::get_f64("self_talk_on_click_chance").unwrap_or(0.25),
            ),
            image_chance_level: config::nearest_level(
                &selftalk::IMAGE_CHANCES.map(|(_, v)| v),
                config::get_f64("self_talk_image_chance").unwrap_or(0.2),
            ),
            image_scale_level: config::nearest_level(
                &bubble::IMAGE_SCALE_LEVELS.map(|(_, v)| v),
                config::get_f64("bubble_image_scale").unwrap_or(1.0),
            ),
            throw_level: config::nearest_level(
                &physics::THROW_LEVELS.map(|(_, v)| v),
                config::get_f64("throw_strength").unwrap_or(1.0),
            ),
            todo_on: config::get_bool("todo_reminders").unwrap_or(true),
            festival_on: config::get_bool("festival_reminders").unwrap_or(true),
            chime_on: config::get_bool(chime::ENABLED_KEY).unwrap_or(false),
            weather_on: config::get_bool("show_weather").unwrap_or(true),
            explain_on: config::get_bool(explain::ENABLED_KEY).unwrap_or(false),
        }
    }

    /// 把窗口级的几项换成某一只宠物自己的值，用来给它的右键菜单标出当前档
    fn with_pet(mut self, pet: &pet_settings::PetSettings) -> Self {
        self.opacity = pet.opacity;
        self.speed = pet.speed;
        self.lock = pet.lock;
        self.shift_only = pet.shift_only;
        self.power_on = pet.power_save_idle_secs > 0;
        self.throw_level =
            config::nearest_level(&physics::THROW_LEVELS.map(|(_, v)| v), pet.throw_strength);
        self
    }
}

/// 不透明度档位（步进 10%，下限与 `config::OPACITY_MIN` 一致）
const OPACITY_LEVELS: [u32; 10] = [100, 90, 80, 70, 60, 50, 40, 30, 20, 10];
/// 播放速率档位（步进 0.25）
const SPEED_LEVELS: [u32; 5] = [100, 125, 150, 175, 200];
/// 音量档位（步进 10%）
const VOLUME_LEVELS: [i64; 10] = [100, 90, 80, 70, 60, 50, 40, 30, 20, 10];

/// 「设置」子菜单：不透明度与播放速率按档位选取（当前档带「✓」前缀），开关用勾选项；改动即时生效，无需重启。
/// 设置项的 ID 带调用方给的前缀：托盘菜单改的是全局默认值，右键菜单里窗口级的几项只改被右键的那一只
#[allow(clippy::too_many_lines)] // 菜单内容的罗列，拆成小函数反而难读
fn settings_submenu(prefix: &str, snap: &SettingsSnapshot) -> MenuItemDef {
    MenuItemDef::Submenu {
        label: "设置".to_string(),
        children: vec![
            MenuItemDef::Submenu {
                label: "不透明度".to_string(),
                children: OPACITY_LEVELS
                    .iter()
                    .map(|lv| {
                        let label = if (f64::from(*lv) / 100.0 - snap.opacity).abs() < 1e-9 {
                            format!("✓ {lv}%")
                        } else {
                            format!("{lv}%")
                        };
                        item(&format!("{prefix}opacity.{lv}"), &label)
                    })
                    .collect(),
            },
            MenuItemDef::Submenu {
                label: "播放速率".to_string(),
                children: SPEED_LEVELS
                    .iter()
                    .map(|lv| {
                        let label = if (f64::from(*lv) / 100.0 - snap.speed).abs() < 1e-9 {
                            format!("✓ {lv}%")
                        } else {
                            format!("{lv}%")
                        };
                        item(&format!("{prefix}speed.{lv}"), &label)
                    })
                    .collect(),
            },
            check(&format!("{prefix}lock"), "锁定位置", snap.lock),
            check(
                &format!("{prefix}shift"),
                "仅限 SHIFT 拖动",
                snap.shift_only,
            ),
            check(&format!("{prefix}power"), "省电模式", snap.power_on),
            MenuItemDef::Submenu {
                label: "声音".to_string(),
                children: vec![
                    check(&format!("{prefix}sound"), "点击音效", snap.sound_on),
                    MenuItemDef::Submenu {
                        label: "音量".to_string(),
                        children: VOLUME_LEVELS
                            .iter()
                            .map(|lv| {
                                let label = if *lv == snap.volume {
                                    format!("✓ {lv}%")
                                } else {
                                    format!("{lv}%")
                                };
                                item(&format!("{prefix}vol.{lv}"), &label)
                            })
                            .collect(),
                    },
                    check(&format!("{prefix}tts"), "朗读台词", snap.tts_on),
                ],
            },
            MenuItemDef::Submenu {
                label: "说话".to_string(),
                children: vec![
                    MenuItemDef::Submenu {
                        label: "待机频率".to_string(),
                        children: selftalk::IDLE_TALK_LEVELS
                            .iter()
                            .enumerate()
                            .map(|(i, (name, _, _))| {
                                let label = if i == snap.idle_level {
                                    format!("✓ {name}")
                                } else {
                                    name.to_string()
                                };
                                item(&format!("{prefix}idle.{i}"), &label)
                            })
                            .collect(),
                    },
                    check(
                        &format!("{prefix}clicktalk"),
                        "点击回应",
                        snap.click_talk_on,
                    ),
                    MenuItemDef::Submenu {
                        label: "回应频率".to_string(),
                        children: selftalk::CLICK_TALK_CHANCES
                            .iter()
                            .enumerate()
                            .map(|(i, (name, _))| {
                                let label = if i == snap.click_chance_level {
                                    format!("✓ {name}")
                                } else {
                                    name.to_string()
                                };
                                item(&format!("{prefix}chance.{i}"), &label)
                            })
                            .collect(),
                    },
                    MenuItemDef::Submenu {
                        label: "配图".to_string(),
                        children: selftalk::IMAGE_CHANCES
                            .iter()
                            .enumerate()
                            .map(|(i, (name, _))| {
                                let label = if i == snap.image_chance_level {
                                    format!("✓ {name}")
                                } else {
                                    name.to_string()
                                };
                                item(&format!("{prefix}image.{i}"), &label)
                            })
                            .collect(),
                    },
                ],
            },
            MenuItemDef::Submenu {
                label: "玩法".to_string(),
                children: vec![
                    MenuItemDef::Submenu {
                        label: "配图大小".to_string(),
                        children: bubble::IMAGE_SCALE_LEVELS
                            .iter()
                            .enumerate()
                            .map(|(i, (name, _))| {
                                let label = if i == snap.image_scale_level {
                                    format!("✓ {name}")
                                } else {
                                    name.to_string()
                                };
                                item(&format!("{prefix}imgscale.{i}"), &label)
                            })
                            .collect(),
                    },
                    MenuItemDef::Submenu {
                        label: "甩出力度".to_string(),
                        children: physics::THROW_LEVELS
                            .iter()
                            .enumerate()
                            .map(|(i, (name, _))| {
                                let label = if i == snap.throw_level {
                                    format!("✓ {name}")
                                } else {
                                    name.to_string()
                                };
                                item(&format!("{prefix}throw.{i}"), &label)
                            })
                            .collect(),
                    },
                ],
            },
            MenuItemDef::Submenu {
                label: "提醒".to_string(),
                children: vec![
                    check(&format!("{prefix}todorem"), "待办提醒", snap.todo_on),
                    check(&format!("{prefix}festrem"), "节日提醒", snap.festival_on),
                    check(&format!("{prefix}weather"), "天气预报", snap.weather_on),
                    check(&format!("{prefix}chime"), "整点报时", snap.chime_on),
                ],
            },
            MenuItemDef::Submenu {
                label: "AI".to_string(),
                children: vec![check(
                    &format!("{prefix}explain"),
                    "吃掉文件时讲解内容",
                    snap.explain_on,
                )],
            },
        ],
    }
}

/// 「屏幕工具」子菜单：对宠物所在的那块截图做几种事
fn screen_tools_submenu() -> MenuItemDef {
    MenuItemDef::Submenu {
        label: "屏幕工具".to_string(),
        children: vec![
            item(&format!("{MENU_SCREEN_PREFIX}look"), "看看屏幕"),
            item(&format!("{MENU_SCREEN_PREFIX}ocr"), "识别屏幕上的字"),
            item(&format!("{MENU_SCREEN_PREFIX}translate"), "翻译屏幕上的字"),
        ],
    }
}

/// 托盘菜单（无「关闭这只」：托盘不指向具体窗口；显隐针对全部桌宠，所以保留）
fn tray_menu_defs(
    autostart_on: bool,
    chars: &[CharacterEntry],
    current: &str,
    settings: &SettingsSnapshot,
) -> Vec<MenuItemDef> {
    let mut defs = vec![
        item(MENU_NEW, "新增一只"),
        item(MENU_HIDE, "隐藏桌宠"),
        item(MENU_LOGS, "打开日志文件夹"),
        item(MENU_UPDATE, "检查更新"),
        item(MENU_WEATHER, "今天天气"),
        item(MENU_BALANCE, "查询余额"),
        item(MENU_CHAT, "AI 对话"),
        screen_tools_submenu(),
        check(MENU_AUTOSTART, "开机自启", autostart_on),
        settings_submenu(MENU_SET_PREFIX, settings),
        item(MENU_EXIT, "退出"),
    ];
    insert_custom_commands(&mut defs);
    defs.extend(agent_link_submenu());
    append_character_submenu(&mut defs, chars, current);
    defs
}

/// 菜单里使用的角色条目：把扫描到的角色整理成纯数据，让菜单构建保持无副作用
struct CharacterEntry {
    id: String,
    display_name: String,
}

/// config 里声明了联动的 Agent 时，在自定义命令之后插入「Agent 联动」子菜单，每个 Agent 一个开关
fn agent_link_submenu() -> Option<MenuItemDef> {
    let children: Vec<MenuItemDef> = agent_link::agents()
        .iter()
        .map(|agent| {
            check(
                &format!("{MENU_AGENT_PREFIX}{}", agent.key),
                &agent.name,
                agent_link::is_enabled(&agent.key),
            )
        })
        .collect();
    (!children.is_empty()).then(|| MenuItemDef::Submenu {
        label: "Agent 联动".to_string(),
        children,
    })
}

/// 有多个角色时在「退出」前插入「角色」子菜单，当前角色带「✓」前缀
fn append_character_submenu(defs: &mut Vec<MenuItemDef>, chars: &[CharacterEntry], current: &str) {
    if chars.len() < 2 {
        return;
    }
    let children = chars
        .iter()
        .map(|c| {
            // 当前角色用「✓」前缀标记（勾选项的点击事件在弹出菜单里不可靠，改用普通项）
            let label = if c.id == current {
                format!("✓ {}", c.display_name)
            } else {
                c.display_name.clone()
            };
            item(&format!("{MENU_CHAR_PREFIX}{}", c.id), &label)
        })
        .collect::<Vec<_>>();
    defs.insert(
        defs.len() - 1,
        MenuItemDef::Submenu {
            label: "角色".to_string(),
            children,
        },
    );
}

/// events 类下的子分类名，去重排序；直接放在 events/ 下的片段不算子分类
fn events_subcategories(lib: &Library) -> Vec<String> {
    events_subcategories_of(&lib.clips_in_category("events"))
}

fn events_subcategories_of(ids: &[ClipId]) -> Vec<String> {
    let mut subs: Vec<String> = ids
        .iter()
        .filter_map(|id| {
            let segs: Vec<&str> = id.0.split('/').collect();
            (segs.len() >= 3).then(|| segs[1].to_string())
        })
        .collect();
    subs.sort();
    subs.dedup();
    subs
}

fn menu_item(id: &str, label: &str) -> muda::MenuItem {
    muda::MenuItem::with_id(muda::MenuId::new(id), label, true, None)
}

/// 把 Menu 与 Submenu 的 append 统一成一个入口，递归构建子菜单用
trait AppendItem {
    fn append_item(&self, item: &dyn muda::IsMenuItem) -> muda::Result<()>;
}

impl AppendItem for muda::Menu {
    fn append_item(&self, item: &dyn muda::IsMenuItem) -> muda::Result<()> {
        self.append(item)
    }
}

impl AppendItem for muda::Submenu {
    fn append_item(&self, item: &dyn muda::IsMenuItem) -> muda::Result<()> {
        self.append(item)
    }
}

/// 按菜单定义递归构建菜单
fn append_defs(menu: &impl AppendItem, defs: &[MenuItemDef]) -> muda::Result<()> {
    for def in defs {
        match def {
            MenuItemDef::Item { id, label } => {
                menu.append_item(&menu_item(id, label))?;
            }
            MenuItemDef::Check { id, label, checked } => {
                // 构造函数最后两个布尔参数依次是「能否点击」和「是否勾选」
                menu.append_item(&muda::CheckMenuItem::with_id(
                    muda::MenuId::new(id),
                    label,
                    true,
                    *checked,
                    None,
                ))?;
            }
            MenuItemDef::Submenu { label, children } => {
                let sub = muda::Submenu::with_id(
                    muda::MenuId::new(format!("submenu.{label}")),
                    label,
                    true,
                );
                append_defs(&sub, children)?;
                menu.append_item(&sub)?;
            }
        }
    }
    Ok(())
}

fn build_menu(defs: &[MenuItemDef]) -> muda::Result<muda::Menu> {
    let menu = muda::Menu::new();
    append_defs(&menu, defs)?;
    Ok(menu)
}

fn build_context_menu(
    lib: &Library,
    autostart_on: bool,
    chars: &[CharacterEntry],
    current: &str,
    settings: &SettingsSnapshot,
) -> muda::Result<muda::Menu> {
    build_menu(&context_menu_defs(
        &events_subcategories(lib),
        autostart_on,
        chars,
        current,
        settings,
    ))
}

fn build_tray_menu(
    autostart_on: bool,
    chars: &[CharacterEntry],
    current: &str,
    settings: &SettingsSnapshot,
) -> muda::Result<muda::Menu> {
    build_menu(&tray_menu_defs(autostart_on, chars, current, settings))
}

fn build_tray(
    menu: muda::Menu,
    icon: tray_icon::Icon,
) -> Result<tray_icon::TrayIcon, tray_icon::Error> {
    tray_icon::TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("桌宠（双击托盘新增一只）")
        .with_icon(icon)
        .build()
}

/// 在系统文件管理器中打开目录
fn open_in_file_manager(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let mut cmd = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    // explorer 成功时也可能返回非零，忽略退出码
    let mut cmd = std::process::Command::new("explorer");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = std::process::Command::new("xdg-open");
    let _ = cmd.arg(path).spawn();
}

fn clip_loader(
    proxy: &EventLoopProxy<UserEvent>,
) -> impl Fn(ClipId, Arc<ClipFrames>) + Send + 'static {
    let proxy = proxy.clone();
    move |cid, frames| {
        let _ = proxy.send_event(UserEvent::ClipLoaded(cid, frames));
    }
}

fn parse_pos_env() -> Option<(f64, f64)> {
    let v = std::env::var("DS_PET_POS").ok()?;
    let (x, y) = v.split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

fn default_spawn_pos(event_loop: &ActiveEventLoop) -> (f64, f64) {
    let mon = event_loop
        .primary_monitor()
        .or_else(|| event_loop.available_monitors().next());
    match mon {
        Some(m) => {
            let size: winit::dpi::LogicalSize<f64> = m.size().to_logical(m.scale_factor());
            let x = anim::rand_range(0.08, 0.88) * (size.width - window::WIN_W).max(0.0);
            let y = (size.height - window::WIN_H - 90.0).max(10.0); // 菜单栏/程序坞上方
            (x, y)
        }
        None => (240.0, 160.0),
    }
}

/// 物理世界的地面边界取主屏的逻辑像素尺寸（拿不到显示器时给一个常见值兜底）
fn monitor_bounds(mon: Option<winit::monitor::MonitorHandle>) -> physics::Bounds {
    match mon {
        Some(m) => {
            let size: winit::dpi::LogicalSize<f64> = m.size().to_logical(m.scale_factor());
            physics::Bounds {
                width: size.width,
                height: size.height,
            }
        }
        None => physics::Bounds {
            width: 1512.0,
            height: 982.0,
        },
    }
}

/// 把存档位置换算成全局逻辑坐标：显示器在线就用它的原点，离线时先落主屏并标记等待。
/// 返回 (全局坐标, 是否在等待目标显示器)
fn restore_to_global(
    event_loop: &ActiveEventLoop,
    saved: &positions::PetPos,
) -> ((f64, f64), bool) {
    let monitors: Vec<_> = event_loop.available_monitors().collect();
    let online: Vec<String> = monitors
        .iter()
        .map(|m| {
            positions::monitor_fingerprint(m.name().as_deref(), (m.size().width, m.size().height))
        })
        .collect();
    let primary = event_loop
        .primary_monitor()
        .and_then(|p| online.iter().position(|f| *f == fingerprint_of(&p)))
        .unwrap_or(0);
    let (idx, waiting) = positions::resolve(saved, &online, primary);
    match monitors.get(idx) {
        Some(m) => (monitor_relative_to_global(m, saved.x, saved.y), waiting),
        None => ((240.0, 160.0), waiting),
    }
}

/// 计算 `MonitorHandle` 的显示器指纹
fn fingerprint_of(m: &winit::monitor::MonitorHandle) -> String {
    positions::monitor_fingerprint(m.name().as_deref(), (m.size().width, m.size().height))
}

/// 把显示器内坐标换算成全局逻辑坐标（并限制在该显示器范围内）
fn monitor_relative_to_global(m: &winit::monitor::MonitorHandle, x: f64, y: f64) -> (f64, f64) {
    let scale = m.scale_factor();
    let origin: winit::dpi::LogicalPosition<f64> = m.position().to_logical(scale);
    let size: winit::dpi::LogicalSize<f64> = m.size().to_logical(scale);
    positions::to_global(
        (origin.x, origin.y),
        (size.width, size.height),
        x,
        y,
        (window::WIN_W, window::WIN_H),
    )
}

impl App {
    /// 切换角色：重新加载该角色的 `Library` 并对所有窗口生效，同时更新托盘图标和菜单里的当前角色标记，并记住这次的选择
    fn switch_character(&mut self, char_id: &str) {
        if char_id == self.current_character {
            return;
        }
        if !self.characters.iter().any(|c| c.id == char_id) {
            log::warn!("未知角色：{char_id}");
            return;
        }
        let root = entry_root(char_id).unwrap_or_else(assets::locate_assets_root);
        let new_lib = match Library::load(&root) {
            Ok(l) => Arc::new(l),
            Err(e) => {
                log::error!("角色资产加载失败（{char_id}）：{e}");
                return;
            }
        };

        // 常驻的 idle `ClipFrames`（持引用防缓存驱逐）随角色切换重新绑定到新角色
        let idle_clip = new_lib.find_idle();
        let idle_frames = idle_clip
            .as_ref()
            .and_then(|id| new_lib.get_or_load(id, clip_loader(&self.proxy)));
        self.idle_clip = idle_clip;
        self.idle_frames = idle_frames;

        self.current_character = char_id.to_string();
        config::set("character", char_id);
        let lib = new_lib.clone();
        for pet in &mut self.pets {
            pet.switch_library(lib.clone());
        }
        self.lib = lib;

        // 托盘图标换成新角色 idle 首帧
        if let Some(tray) = &self.tray
            && let Some(idle) = self.lib.find_idle()
            && let Some(frame) = self.lib.first_frame(&idle)
        {
            let icon = tray::tray_icon_from_frame(&frame.0);
            let _ = tray.set_icon(Some(icon));
        }
        // 重建两处菜单，刷新里面的当前角色标记
        let autostart_on = autostart::is_enabled();
        if let Ok(menu) = build_context_menu(
            &self.lib,
            autostart_on,
            &self.characters,
            &self.current_character,
            &SettingsSnapshot::from_config(),
        ) {
            self.ctx_menu = std::rc::Rc::new(menu);
        }
        if let Some(tray) = &self.tray
            && let Ok(menu) = build_tray_menu(
                autostart_on,
                &self.characters,
                &self.current_character,
                &SettingsSnapshot::from_config(),
            )
        {
            tray.set_menu(Some(Box::new(menu)));
        }
        log::info!("已切换角色：{char_id}");
    }

    /// 把全部桌宠显示或隐藏。隐藏时不播动画、不算物理，恢复显示后动画重新播放，不会快进
    fn toggle_pets_visible(&mut self) {
        self.pets_hidden = !self.pets_hidden;
        for pet in &mut self.pets {
            pet.set_visible(!self.pets_hidden);
        }
        log::info!(
            "{}",
            if self.pets_hidden {
                "桌宠已隐藏"
            } else {
                "桌宠已显示"
            }
        );
    }

    fn spawn_pet(&mut self, event_loop: &ActiveEventLoop, at: Option<(f64, f64)>) {
        if self.pets.len() >= MAX_PETS {
            log::warn!("窗口数量已达上限 {MAX_PETS}，忽略新增请求");
            return;
        }
        // 位置的优先级：先显式指定，其次首窗的环境变量，再是存档恢复，最后随机落位
        let mut deferred = None;
        let pos = at.or_else(|| {
            parse_pos_env()
                .filter(|_| self.pets.is_empty())
                .or_else(|| {
                    self.restore_queue.pop_front().map(|saved| {
                        let (global, waiting) = restore_to_global(event_loop, &saved);
                        if waiting {
                            deferred = Some(saved);
                        }
                        global
                    })
                })
                .or_else(|| Some(default_spawn_pos(event_loop)))
        });
        // 多开随机起始相位
        let offset = (anim::rand_u64() % 150) as usize;
        // 存档里的设置按新增的先后还回去；不是从存档恢复的，从全局默认值起步
        let settings = self
            .saved_settings
            .front()
            .cloned()
            .unwrap_or_else(pet_settings::PetSettings::global);
        match PetWindow::new(
            event_loop,
            self.lib.clone(),
            self.proxy.clone(),
            self.gpu.clone(),
            pos,
            offset,
            &settings,
        ) {
            Ok(pet) => {
                self.saved_settings.pop_front();
                self.pet_settings.push(settings);
                log::info!(
                    "新增宠物窗口 {:?}（共 {} 只）",
                    pet.id(),
                    self.pets.len() + 1
                );
                if let Some(saved) = deferred {
                    // 目标显示器暂不在线：先落主屏，等它上线再挪过去；期间的临时坐标不写入存档
                    self.pending_restore.push(PendingRestore {
                        pet: pet.id(),
                        pos: saved,
                    });
                }
                let body_pos = pet.window_pos_logical().unwrap_or((240.0, 160.0));
                self.physics.pets.push(physics::PetBody::new(body_pos));
                self.pets.push(pet);
            }
            Err(e) => log::error!("创建宠物窗口失败：{e}"),
        }
    }

    fn remove_pet(&mut self, id: WindowId) {
        // CloseRequested 与随后窗口销毁的 Destroyed 会各调一次，找不到时静默跳过
        if let Some(pos) = self.pets.iter().position(|p| p.id() == id) {
            self.pets.remove(pos);
            self.physics.pets.remove(pos);
            self.pet_settings.remove(pos);
            log::info!("关闭宠物窗口（剩余 {} 只）", self.pets.len());
            if self.pets.is_empty() {
                log::info!("全部窗口已关闭，托盘保活中（托盘「新增一只」可召回）");
            }
        }
    }

    /// 开关一个 Agent 的联动并重建托盘菜单刷新勾选态；右键菜单每次弹出前都会重建
    fn toggle_agent_link(&mut self, key: &str) {
        let value = agent_link::with_enabled(
            config::get(agent_link::KEY).as_ref(),
            key,
            !agent_link::is_enabled(key),
        );
        config::set(agent_link::KEY, value);
        // 重新打开时从头对上事件文件，之前的状态不带回来说
        self.agent_states.remove(key);
        let settings = SettingsSnapshot::from_config();
        if let Some(tray) = &self.tray
            && let Ok(menu) = build_tray_menu(
                autostart::is_enabled(),
                &self.characters,
                &self.current_character,
                &settings,
            )
        {
            tray.set_menu(Some(Box::new(menu)));
        }
    }

    /// Agent 的状态变了：该说的时候说一句，开始干活时再播一段动画
    fn on_agent_event(&mut self, key: &str, name: &str, event: &agent_link::Event) {
        let previous = self.agent_states.insert(key.to_string(), event.state);
        let Some(notice) = agent_link::notice(previous, event) else {
            return;
        };
        log::debug!("Agent {key} 进入 {:?}：{notice:?}", event.state);
        if notice == agent_link::Notice::Started
            && let Some(pet) = self.pets.first_mut()
        {
            // 从 events 类里挑一段来播
            let clips = self.lib.clips_in_category("events");
            if let Some(clip) = clips.get((anim::rand_u64() % clips.len().max(1) as u64) as usize) {
                pet.trigger_clip(&clip.0);
            }
        }
        self.notify(agent_link::line(name, event, notice));
    }

    /// 切换开机自启并重建两处菜单刷新勾选态
    fn toggle_autostart(&mut self) {
        let ok = if autostart::is_enabled() {
            autostart::disable()
        } else {
            autostart::enable()
        };
        if !ok {
            log::error!("切换开机自启失败");
            return;
        }
        let on = autostart::is_enabled();
        if let Ok(menu) = build_context_menu(
            &self.lib,
            on,
            &self.characters,
            &self.current_character,
            &SettingsSnapshot::from_config(),
        ) {
            self.ctx_menu = std::rc::Rc::new(menu);
        }
        if let Some(tray) = &self.tray
            && let Ok(menu) = build_tray_menu(
                on,
                &self.characters,
                &self.current_character,
                &SettingsSnapshot::from_config(),
            )
        {
            tray.set_menu(Some(Box::new(menu)));
        }
    }

    /// 应用托盘菜单「设置」里的一项改动：写入 config 作为全局默认值，对所有窗口立即生效，并重建两处菜单刷新显示
    #[allow(clippy::too_many_lines)] // 一个设置项一个分支的平铺写法
    fn apply_setting(&mut self, rest: &str) {
        let (name, value) = split_setting_id(rest);
        let percent = value.parse::<i64>().ok().and_then(|v| {
            (1..=200)
                .contains(&v)
                .then_some(f64::from(v as u32) / 100.0)
        });
        match name {
            // 档位值以整数百分比编码，避免 ID 里出现小数点
            "opacity" => {
                let Some(v) = percent else { return };
                config::set("opacity", config::clamp_opacity(v));
            }
            "speed" => {
                let Some(v) = percent else { return };
                config::set("playback_speed", v.clamp(1.0, 2.0));
            }
            // 开关项翻转当前值
            "lock" => {
                let on = !config::get_bool("lock_position").unwrap_or(false);
                config::set("lock_position", on);
            }
            "shift" => {
                let on = !config::get_bool("shift_drag_only").unwrap_or(false);
                config::set("shift_drag_only", on);
            }
            "power" => {
                let on = config::get_i64("power_saving_idle_secs").unwrap_or(0) == 0;
                config::set(
                    "power_saving_idle_secs",
                    if on { pet_settings::POWER_ON_SECS } else { 0 },
                );
            }
            "sound" => {
                let on = !config::get_bool("click_sound_enabled").unwrap_or(true);
                config::set("click_sound_enabled", on);
            }
            "tts" => {
                let on = !config::get_bool("tts_enabled").unwrap_or(false);
                config::set("tts_enabled", on);
            }
            "todorem" => {
                let on = !config::get_bool("todo_reminders").unwrap_or(true);
                config::set("todo_reminders", on);
            }
            "festrem" => {
                let on = !config::get_bool("festival_reminders").unwrap_or(true);
                config::set("festival_reminders", on);
            }
            "chime" => {
                let on = !config::get_bool(chime::ENABLED_KEY).unwrap_or(false);
                config::set(chime::ENABLED_KEY, on);
            }
            "weather" => {
                let on = !config::get_bool("show_weather").unwrap_or(true);
                config::set("show_weather", on);
            }
            "explain" => {
                let on = !config::get_bool(explain::ENABLED_KEY).unwrap_or(false);
                config::set(explain::ENABLED_KEY, on);
            }
            "vol" => {
                let Some(v) = percent else { return };
                let pct = (v * 100.0).round() as i64;
                if (1..=100).contains(&pct) {
                    config::set("click_sound_volume", pct);
                }
            }
            "idle" => {
                let Some(idx) = value.parse::<usize>().ok() else {
                    return;
                };
                let Some(&(_, min, max)) = selftalk::IDLE_TALK_LEVELS.get(idx) else {
                    return;
                };
                config::set("self_talk_min_secs", min);
                config::set("self_talk_max_secs", max);
            }
            "clicktalk" => {
                let on = !config::get_bool("self_talk_on_click").unwrap_or(true);
                config::set("self_talk_on_click", on);
            }
            "chance" => {
                let Some(idx) = value.parse::<usize>().ok() else {
                    return;
                };
                let Some(&(_, v)) = selftalk::CLICK_TALK_CHANCES.get(idx) else {
                    return;
                };
                config::set("self_talk_on_click_chance", v);
            }
            "image" => {
                let Some(idx) = value.parse::<usize>().ok() else {
                    return;
                };
                let Some(&(_, v)) = selftalk::IMAGE_CHANCES.get(idx) else {
                    return;
                };
                config::set("self_talk_image_chance", v);
            }
            "imgscale" => {
                let Some(idx) = value.parse::<usize>().ok() else {
                    return;
                };
                let Some(&(_, v)) = bubble::IMAGE_SCALE_LEVELS.get(idx) else {
                    return;
                };
                config::set("bubble_image_scale", v);
            }
            "throw" => {
                let Some(idx) = value.parse::<usize>().ok() else {
                    return;
                };
                let Some(&(_, v)) = physics::THROW_LEVELS.get(idx) else {
                    return;
                };
                config::set("throw_strength", v);
            }
            _ => log::debug!("未知设置项：{name}"),
        }
        // 窗口级的几项每只宠物各有一份，全局默认值变了就全部换成新的；其余设置窗口不关心
        if pet_settings::PetSettings::is_window_level(name) {
            for i in 0..self.pets.len() {
                self.pet_settings[i] = pet_settings::PetSettings::global();
                self.pets[i].refresh_settings(&self.pet_settings[i]);
            }
            self.save_pet_settings();
        }
        let settings = SettingsSnapshot::from_config();
        if let Ok(menu) = build_context_menu(
            &self.lib,
            autostart::is_enabled(),
            &self.characters,
            &self.current_character,
            &settings,
        ) {
            self.ctx_menu = std::rc::Rc::new(menu);
        }
        if let Some(tray) = &self.tray
            && let Ok(menu) = build_tray_menu(
                autostart::is_enabled(),
                &self.characters,
                &self.current_character,
                &settings,
            )
        {
            tray.set_menu(Some(Box::new(menu)));
        }
    }

    /// 应用右键菜单「设置」里的一项改动：窗口级的几项只改被右键的那一只，全局默认值不动；
    /// 其余设置整个程序一份，与托盘菜单走同一条路
    fn apply_pet_setting(&mut self, rest: &str) {
        let (name, value) = split_setting_id(rest);
        if !pet_settings::PetSettings::is_window_level(name) {
            self.apply_setting(rest);
            return;
        }
        let Some(target) = self.menu_target else {
            return;
        };
        let Some(pos) = self.pets.iter().position(|p| p.id() == target) else {
            return;
        };
        if self.pet_settings[pos].apply(name, value) {
            self.pets[pos].refresh_settings(&self.pet_settings[pos]);
            self.save_pet_settings();
        } else {
            log::debug!("未知设置项：{name}");
        }
    }

    fn handle_menu_id(&mut self, event_loop: &ActiveEventLoop, id: &str) {
        log::debug!("MenuEvent 收到：{id}");
        match id {
            MENU_NEW => self.spawn_pet(event_loop, None),
            MENU_CLOSE => {
                if let Some(target) = self.menu_target.take() {
                    self.remove_pet(target);
                }
            }
            MENU_LOGS => open_in_file_manager(&logging::log_dir()),
            MENU_AUTOSTART => self.toggle_autostart(),
            MENU_EXIT => {
                self.save_positions();
                event_loop.exit();
            }
            _ if let Some(char_id) = id.strip_prefix(MENU_CHAR_PREFIX) => {
                self.switch_character(char_id);
            }
            MENU_HIDE => self.toggle_pets_visible(),
            MENU_SPIN => {
                let _ = self.proxy.send_event(UserEvent::SpinPet);
            }
            MENU_DIVINATION => self.report_daily_lot(),
            MENU_UPDATE => self.check_for_update(true),
            MENU_WEATHER => self.fetch_weather(true),
            MENU_BALANCE => self.fetch_balance(true),
            MENU_CHAT => self.toggle_chat(event_loop),
            _ if let Some(rest) = id.strip_prefix(MENU_SET_PREFIX) => {
                self.apply_setting(rest);
            }
            _ if let Some(rest) = id.strip_prefix(MENU_PET_SET_PREFIX) => {
                self.apply_pet_setting(rest);
            }
            _ if let Some(key) = id.strip_prefix(MENU_AGENT_PREFIX) => {
                self.toggle_agent_link(key);
            }
            _ if let Some(rest) = id.strip_prefix(MENU_COMMAND_PREFIX) => {
                if let Some(command) = custom_menu::command_for(rest) {
                    custom_menu::run(&command.command);
                }
            }
            _ if let Some(task) = id.strip_prefix(MENU_SCREEN_PREFIX) => {
                if let Some(task) = match task {
                    "look" => Some(screen::Task::Look),
                    "ocr" => Some(screen::Task::Ocr),
                    "translate" => Some(screen::Task::Translate),
                    _ => None,
                } {
                    self.look_at_screen(task);
                }
            }
            _ if let Some(spec) = id.strip_prefix(MENU_ANIM_PREFIX) => {
                let _ = self
                    .proxy
                    .send_event(UserEvent::TriggerClip(spec.to_string()));
            }
            _ => log::debug!("未知菜单项：{id}"),
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.spawned_initial {
            self.spawned_initial = true;
            self.physics.bounds = monitor_bounds(
                event_loop
                    .primary_monitor()
                    .or_else(|| event_loop.available_monitors().next()),
            );
            self.spawn_pet(event_loop, None);
            // 调试与自动化验证用：带上这个环境变量启动时直接打开对话窗口
            if std::env::var_os("DS_PET_OPEN_CHAT").is_some() {
                self.toggle_chat(event_loop);
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::ClipLoaded(id, frames) => {
                self.lib.install_loaded(&id, &frames);
                if self.idle_clip.as_ref() == Some(&id) && self.idle_frames.is_none() {
                    self.idle_frames = Some(frames.clone());
                }
                for pet in &mut self.pets {
                    if pet.anim.on_clip_loaded(&id, frames.clone()) {
                        log::debug!("clip {id} 就绪，开始播放");
                    }
                }
            }
            UserEvent::SpawnPet { at } => self.spawn_pet(event_loop, at),
            UserEvent::TriggerClip(spec) => {
                // 右键菜单在具体宠物上弹出，触发也落在它身上
                if let Some(target) = self.menu_target
                    && let Some(pet) = self.pets.iter_mut().find(|p| p.id() == target)
                    && !pet.trigger_clip(&spec)
                {
                    log::debug!("触发被拒绝：{spec}");
                }
            }
            UserEvent::SpinPet => {
                // 右键菜单在具体宠物上弹出，回旋也落在它身上
                if let Some(target) = self.menu_target
                    && let Some(pet) = self.pets.iter_mut().find(|p| p.id() == target)
                {
                    pet.start_spin();
                }
            }
            UserEvent::SelfTalk {
                pet_id,
                line,
                clip_name,
            } => {
                log::info!("自言自语：{line}");
                // 台词同时朗读；speak 内部检查 tts_enabled，未开时静默
                crate::tts::speak(&line);
                if let Some(clip) = clip_name
                    && let Some(pet) = self.pets.iter_mut().find(|p| p.id() == pet_id)
                {
                    pet.trigger_clip(&clip);
                }
                // 气泡走统一队列：串行展示，当前气泡关闭后按优先级取下一条
                self.show_bubble(
                    pet_id,
                    crate::bubble::BubbleContent {
                        media: crate::bubble::BubbleMedia::Text(line.clone()),
                        duration_secs: 0.0,
                        priority: crate::bubble::Priority::Normal,
                    },
                );
            }
            UserEvent::SelfTalkImage { pet_id, png } => {
                log::info!("自言自语：展示一张配图");
                self.show_bubble(
                    pet_id,
                    crate::bubble::BubbleContent {
                        media: crate::bubble::BubbleMedia::Image(png),
                        duration_secs: 0.0,
                        priority: crate::bubble::Priority::Normal,
                    },
                );
            }
            UserEvent::PetAte { pet_id, line, path } => {
                log::info!("吃掉文件：{line}");
                // 吃东西用「吃Token」的动画
                if let Some(clip) = crate::selftalk::matching_text_clip("吃Token")
                    && let Some(pet) = self.pets.iter_mut().find(|p| p.id() == pet_id)
                {
                    pet.trigger_clip(clip);
                }
                self.show_bubble(
                    pet_id,
                    crate::bubble::BubbleContent {
                        media: crate::bubble::BubbleMedia::Text(line),
                        duration_secs: 0.0,
                        priority: crate::bubble::Priority::Normal,
                    },
                );
                self.explain_file(path);
            }
            UserEvent::FileExplained { file_name, result } => {
                self.show_file_explanation(event_loop, &file_name, result);
            }
            UserEvent::ScreenLooked { task, result } => {
                self.on_screen_looked(event_loop, task, result);
            }
            UserEvent::KeysLoaded { deepseek, ai } => self.on_keys_loaded(deepseek, ai),
            UserEvent::AgentEvent { key, name, event } => self.on_agent_event(&key, &name, &event),
            UserEvent::ChatDelta { request, text } => self.on_chat_delta(request, &text),
            UserEvent::ChatDone { request, result } => self.on_chat_done(request, result),
            UserEvent::BalanceChecked { manual, result } => self.on_balance_checked(manual, result),
            UserEvent::WeatherChecked { manual, result } => self.on_weather_checked(manual, result),
            UserEvent::UpdateChecked { manual, result } => self.on_update_checked(manual, result),
            UserEvent::ExitApp => {
                crate::tts::cleanup();
                self.save_positions();
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        // 对话窗口的事件先交给它自己处理，处理不了的才轮到宠物窗口
        if let Some(chat) = self.chat.as_mut()
            && chat.window_id() == window_id
        {
            match &event {
                WindowEvent::RedrawRequested => chat.draw(),
                WindowEvent::CloseRequested => self.chat = None,
                _ => match chat.on_window_event(&event) {
                    crate::chat_window::ChatAction::None => {}
                    crate::chat_window::ChatAction::Close => self.chat = None,
                    crate::chat_window::ChatAction::Submit(prompt) => self.send_chat(&prompt),
                },
            }
            return;
        }
        match event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => {
                self.remove_pet(window_id);
            }
            WindowEvent::RedrawRequested => {
                if let Some(bubble) = self.bubble.as_mut()
                    && bubble.window_id() == window_id
                {
                    bubble.draw();
                    return;
                }
                if let Some(pet) = self.pets.iter_mut().find(|p| p.id() == window_id) {
                    pet.render();
                }
            }
            _ => {
                // 点击气泡翻页，已是末页则关闭。气泡窗口不在宠物列表里，需要在这里单独处理
                if let WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                    ..
                } = &event
                    && let Some(bubble) = self.bubble.as_mut()
                    && bubble.window_id() == window_id
                {
                    if !bubble.next_page() {
                        self.bubble = None;
                    }
                    return;
                }
                let Some(pos) = self.pets.iter().position(|p| p.id() == window_id) else {
                    return;
                };
                if let Some(WindowRequest::ShowMenu(x, y)) = self.pets[pos].on_window_event(&event)
                {
                    self.menu_target = Some(window_id);
                    // 设置子菜单标的是这一只的当前档，弹出前按它重建
                    let settings =
                        SettingsSnapshot::from_config().with_pet(&self.pet_settings[pos]);
                    if let Ok(menu) = build_context_menu(
                        &self.lib,
                        autostart::is_enabled(),
                        &self.characters,
                        &self.current_character,
                        &settings,
                    ) {
                        self.ctx_menu = std::rc::Rc::new(menu);
                    }
                    // 宠物是置顶层，会盖住菜单与它重叠的行并吃掉那里的点击；弹出期间临时降到普通层级，菜单关闭后恢复
                    platform::set_window_level(
                        &self.pets[pos].window,
                        winit::window::WindowLevel::Normal,
                    );
                    // 分层样式被冲掉的那一下，窗口上已提交的位图随之作废，而菜单弹出期间没有帧会重画；
                    // 样式补回后立刻把当前帧重新提交一次，否则菜单开着的时候窗口是白色的
                    #[cfg(target_os = "windows")]
                    self.pets[pos].render();
                    platform::show_context_menu(&self.ctx_menu, &self.pets[pos].window, x, y);
                    platform::set_window_level(
                        &self.pets[pos].window,
                        winit::window::WindowLevel::AlwaysOnTop,
                    );
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();

        // 托盘菜单 / 右键菜单事件（muda 与 tray-icon 的全局 receiver，轮询转发）
        while let Ok(ev) = muda::MenuEvent::receiver().try_recv() {
            self.handle_menu_id(event_loop, &ev.id.0);
        }
        while let Ok(ev) = tray_icon::TrayIconEvent::receiver().try_recv() {
            if matches!(
                ev,
                tray_icon::TrayIconEvent::DoubleClick { .. }
                    | tray_icon::TrayIconEvent::Click {
                        button: tray_icon::MouseButton::Left,
                        ..
                    }
            ) {
                // 点托盘图标把全部桌宠显示或隐藏；要新增宠物只能通过右键菜单
                self.toggle_pets_visible();
            }
        }

        // 气泡到时自动关闭（drop 掉 BubbleWindow 随即关窗）
        if self
            .bubble
            .as_ref()
            .is_some_and(crate::bubble_window::BubbleWindow::expired)
        {
            self.bubble = None;
        }

        // 当前没有气泡时从队列取下一条；来源宠物已关掉的消息直接丢弃
        while self.bubble.is_none()
            && let Some((pet_id, content)) = self.bubble_queue.pop()
            && let Some(pet) = self.pets.iter().find(|p| p.id() == pet_id)
            && let Some((pos, size)) = pet.window_position_and_size()
        {
            let ui_scale = pet.scale_factor();
            let window = match &content.media {
                crate::bubble::BubbleMedia::Text(text) => {
                    Some(crate::bubble_window::BubbleWindow::new_text(
                        event_loop,
                        &self.gpu,
                        pet_id,
                        pos,
                        size,
                        ui_scale,
                        text,
                        content.duration_secs,
                    ))
                }
                crate::bubble::BubbleMedia::Image(png) => {
                    crate::bubble_window::BubbleWindow::new_image(
                        event_loop,
                        &self.gpu,
                        pet_id,
                        pos,
                        size,
                        ui_scale,
                        png,
                        content.duration_secs,
                    )
                }
            };
            if let Some(window) = window {
                self.bubble = Some(window);
            }
        }

        // 气泡跟随所属宠物移动
        if let Some(bubble) = self.bubble.as_mut()
            && let Some((pos, size)) = self
                .pets
                .iter()
                .find(|p| p.id() == bubble.pet_id())
                .and_then(window::PetWindow::window_position_and_size)
        {
            bubble.follow(pos, size);
        }

        // 每 2 秒检测一次全屏，有应用全屏时自动隐藏，退出全屏后恢复（只做显示/隐藏切换，不覆盖用户手动隐藏的状态）
        if now.duration_since(self.fullscreen_check_at).as_secs_f64() >= 2.0 {
            self.fullscreen_check_at = now;
            let fullscreen = platform::any_app_fullscreen();
            if fullscreen && !self.pets_hidden {
                self.toggle_pets_visible();
                log::info!("检测到全屏应用，自动隐藏桌宠");
            } else if !fullscreen && self.pets_hidden {
                self.toggle_pets_visible();
                log::info!("全屏应用退出，恢复桌宠显示");
            }
        }

        self.enforce_topmost(now);
        self.fire_reminders();

        self.auto_check_update(now);
        self.auto_refresh_balance(now);
        self.auto_watch_screen(now);

        // 隐藏时不播动画、不算物理，只保留菜单能点
        let mut deadline = now + POLL_TICK;
        if !self.pets_hidden {
            for pet in &mut self.pets {
                pet.tick(now);
                if let Some(nf) = pet.anim.next_frame_at() {
                    deadline = deadline.min(nf);
                }
                if pet.is_interacting() {
                    deadline = deadline.min(now + FAST_TICK);
                }
            }

            self.step_physics(now);
        }
        self.maintain_positions(event_loop, now);

        self.tick_chat(now, &mut deadline);

        event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
    }
}

impl App {
    /// 定期确认宠物窗口还在置顶层，被别的程序压下去或改掉层级就重新置顶；隐藏期间不动窗口
    fn enforce_topmost(&mut self, now: Instant) {
        if !topmost::due(self.topmost_check_at, now) {
            return;
        }
        self.topmost_check_at = Some(now);
        if self.pets_hidden {
            return;
        }
        for pet in &mut self.pets {
            if topmost::needs_restore(platform::window_is_topmost(&pet.window)) {
                platform::set_window_level(&pet.window, winit::window::WindowLevel::AlwaysOnTop);
                // Windows 上改层级会重写窗口样式，随即把当前帧重新提交一次
                #[cfg(target_os = "windows")]
                pet.render();
                log::info!("宠物窗口不在置顶层，已重新置顶");
            }
        }
    }

    /// 把宠物所在的那块屏幕截下来交给能看图的模型。用户点的几种任务回答放进对话窗口；
    /// 按间隔的主动去看回答用气泡说出来
    fn look_at_screen(&mut self, task: screen::Task) {
        let manual = task != screen::Task::Watch;
        let Some(key) = self.ai_key.clone() else {
            if manual {
                log::info!("没有设置 AI 对话用的 API Key，看不了屏幕");
                self.notify(
                    "还没有设置 AI 对话用的 API Key：把它写进配置文件的 ai_api_key，重启后生效。"
                        .to_string(),
                );
            }
            return;
        };
        // 右键菜单落在哪只宠物身上就看它所在的屏幕，没有目标时看第一只的
        let target = self
            .menu_target
            .filter(|id| self.pets.iter().any(|p| p.id() == *id))
            .or_else(|| self.pets.first().map(window::PetWindow::id));
        let Some(monitor) = self
            .pets
            .iter()
            .find(|p| Some(p.id()) == target)
            .and_then(|pet| pet.window.current_monitor())
        else {
            if manual {
                log::info!("没有宠物在场上，不知道该看哪块屏幕");
            }
            return;
        };
        let (position, size, scale) = (monitor.position(), monitor.size(), monitor.scale_factor());
        let model = config::get_str(screen::VISION_MODEL_CONFIG)
            .filter(|m| !m.trim().is_empty())
            .or_else(|| config::get_str(chat::MODEL_CONFIG))
            .unwrap_or_else(|| chat::DEFAULT_MODEL.to_string());
        let system_prompt = config::get_str(chat::SYSTEM_PROMPT_CONFIG)
            .unwrap_or_else(|| chat::DEFAULT_SYSTEM_PROMPT.to_string());
        let endpoint = chat::endpoint(
            &config::get_str(chat::BASE_URL_CONFIG)
                .unwrap_or_else(|| chat::DEFAULT_BASE_URL.to_string()),
        );
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = (|| {
                // 截屏要等一拍：菜单收起之后屏幕上才没有它
                if manual {
                    std::thread::sleep(std::time::Duration::from_millis(350));
                }
                let captured = platform::capture_screen(
                    position.x,
                    position.y,
                    size.width,
                    size.height,
                    scale,
                )
                .ok_or_else(|| {
                    "截不了屏：系统没有给「屏幕录制」权限，或者这个平台还不支持".to_string()
                })?;
                let png = screen::prepare(&captured, screen::MAX_WIDTH)
                    .ok_or_else(|| "截图处理失败".to_string())?;
                let body = screen::request_body(&model, &system_prompt, task.prompt(), &png);
                screen::ask(&endpoint, &key, &body).map_err(|e| e.to_string())
            })();
            let _ = proxy.send_event(UserEvent::ScreenLooked { task, result });
        });
    }

    /// 看屏幕的结果：用户点的就把这一问一答放进对话窗口，主动去看的用气泡说一句；失败只在用户点了菜单时提示
    fn on_screen_looked(
        &mut self,
        event_loop: &ActiveEventLoop,
        task: screen::Task,
        result: Result<String, String>,
    ) {
        let manual = task != screen::Task::Watch;
        let text = match result {
            Ok(text) => text,
            Err(e) => {
                log::warn!("看屏幕失败：{e}");
                if manual {
                    self.notify(format!("看不了屏幕：{e}"));
                }
                return;
            }
        };
        if manual {
            self.show_in_chat(event_loop, "看看屏幕上在做什么？".to_string(), text);
        } else if let Some(pet) = self.pets.first().map(window::PetWindow::id) {
            log::info!("主动看屏幕：{text}");
            crate::tts::speak(&text);
            self.show_bubble(
                pet,
                crate::bubble::BubbleContent {
                    media: crate::bubble::BubbleMedia::Text(text),
                    duration_secs: 0.0,
                    priority: crate::bubble::Priority::Normal,
                },
            );
        }
    }

    /// 每隔 config `screen_watch_minutes` 分钟主动看一眼屏幕；设成 0 或没设就不看，启动后先等满一个间隔
    fn auto_watch_screen(&mut self, now: Instant) {
        let minutes = config::get_i64(screen::WATCH_MINUTES_CONFIG).unwrap_or(0);
        let due = self.screen_watch_at.is_none_or(|last| {
            now.duration_since(last).as_secs() >= u64::try_from(minutes).unwrap_or(0) * 60
        });
        if self.screen_watch_at.is_none() {
            self.screen_watch_at = Some(now);
        } else if minutes > 0 && self.ai_key.is_some() && due && !self.pets.is_empty() {
            self.screen_watch_at = Some(now);
            self.look_at_screen(screen::Task::Watch);
        }
    }

    /// 把一问一答放进对话窗口：没开着就开一个，之后可以接着追问
    fn show_in_chat(&mut self, event_loop: &ActiveEventLoop, question: String, answer: String) {
        if self.chat.is_none() {
            // 换了窗口之后，旧请求迟到的回复片段不能再往新窗口里接
            self.chat_request += 1;
            self.chat = Some(crate::chat_window::ChatWindow::new(event_loop, &self.gpu));
        }
        let chat = self.chat.as_mut().expect("对话窗口刚建好或本来就在");
        chat.chat.turns.push(chat::Turn {
            role: chat::Role::User,
            content: question,
        });
        chat.chat.turns.push(chat::Turn {
            role: chat::Role::Assistant,
            content: answer,
        });
        chat.chat.status = chat::Status::Idle;
        chat.redraw();
    }

    /// 吃掉的文件是文本、开关开着、又设了对话用的 key 时，在后台让 AI 讲讲它写了什么
    fn explain_file(&mut self, path: std::path::PathBuf) {
        if !config::get_bool(explain::ENABLED_KEY).unwrap_or(false) {
            return;
        }
        let Some(key) = self.ai_key.clone() else {
            log::info!("没有设置 AI 对话用的 API Key，吃掉的文件不讲解");
            return;
        };
        let model =
            config::get_str(chat::MODEL_CONFIG).unwrap_or_else(|| chat::DEFAULT_MODEL.to_string());
        let system_prompt = config::get_str(chat::SYSTEM_PROMPT_CONFIG)
            .unwrap_or_else(|| chat::DEFAULT_SYSTEM_PROMPT.to_string());
        let endpoint = chat::endpoint(
            &config::get_str(chat::BASE_URL_CONFIG)
                .unwrap_or_else(|| chat::DEFAULT_BASE_URL.to_string()),
        );
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let bytes = std::fs::read(&path).map_err(|e| format!("读不了文件：{e}"))?;
                let text = explain::extract_text(&bytes)
                    .ok_or_else(|| "不是能读的文本文件".to_string())?;
                let file_name = path
                    .file_name()
                    .map_or_else(|| "文件".to_string(), |n| n.to_string_lossy().into_owned());
                let prompt = explain::prompt_for(&file_name, &text);
                let body = explain::request_body(&model, &system_prompt, &prompt);
                explain::ask(&endpoint, &key, &body).map_err(|e| e.to_string())
            })();
            let _ = proxy.send_event(UserEvent::FileExplained {
                file_name: path
                    .file_name()
                    .map_or_else(|| "文件".to_string(), |n| n.to_string_lossy().into_owned()),
                result,
            });
        });
    }

    /// 讲解结果放进对话窗口：没开着就开一个，把这一问一答接在对话后面，之后可以接着追问
    fn show_file_explanation(
        &mut self,
        event_loop: &ActiveEventLoop,
        file_name: &str,
        result: Result<String, String>,
    ) {
        let text = match result {
            Ok(text) => text,
            Err(e) => {
                log::warn!("讲解文件失败：{e}");
                self.notify(format!("「{file_name}」没讲解成：{e}"));
                return;
            }
        };
        self.show_in_chat(event_loop, format!("「{file_name}」讲了什么？"), text);
    }

    /// 钥匙串里的两个 key 读回来了，记下备用
    fn on_keys_loaded(&mut self, deepseek: Option<String>, ai: Option<String>) {
        for (name, key) in [("余额", deepseek.as_ref()), ("AI 对话", ai.as_ref())] {
            log::info!(
                "{}",
                if key.is_some() {
                    format!("已读到{name}用的 API Key")
                } else {
                    format!("没有设置{name}用的 API Key")
                }
            );
        }
        self.deepseek_key = deepseek;
        self.ai_key = ai;
    }

    /// 对话回复到了一段：只认最近一次请求的，接到对话窗口里并重画
    fn on_chat_delta(&mut self, request: u64, text: &str) {
        if request == self.chat_request
            && let Some(chat) = self.chat.as_mut()
        {
            chat.chat.push_delta(text);
            chat.redraw();
        }
    }

    /// 一次对话请求结束：只认最近一次请求的，成功就把状态放回空闲，失败把原因留在状态行
    fn on_chat_done(&mut self, request: u64, result: Result<(), String>) {
        if request == self.chat_request
            && let Some(chat) = self.chat.as_mut()
        {
            if let Err(e) = &result {
                log::warn!("AI 对话失败：{e}");
            }
            chat.chat.finish(result);
            chat.redraw();
        }
    }

    /// 对话窗口开着时的定时处理：光标到点闪烁；并把主循环的唤醒时刻提前到够闪烁用的粒度
    fn tick_chat(&mut self, now: Instant, deadline: &mut Instant) {
        let Some(chat) = self.chat.as_mut() else {
            return;
        };
        if chat.tick(now) {
            chat.redraw();
        }
        *deadline = (*deadline).min(now + CHAT_TICK);
    }

    /// 开关对话窗口：开着就关，没开就开一个并拉到最前
    fn toggle_chat(&mut self, event_loop: &ActiveEventLoop) {
        if self.chat.is_some() {
            self.chat = None;
            return;
        }
        // 关掉再开、或者换了请求之后，旧请求迟到的回复片段就不能再往新窗口里接
        self.chat_request += 1;
        self.chat = Some(crate::chat_window::ChatWindow::new(event_loop, &self.gpu));
        self.chat.as_ref().expect("刚创建的对话窗口").focus();
    }

    /// 把用户输入的那句话发给 AI 接口，回复在后台线程里逐段收回来
    fn send_chat(&mut self, prompt: &str) {
        let (model, system_prompt, base_url) = (
            config::get_str(chat::MODEL_CONFIG).unwrap_or_else(|| chat::DEFAULT_MODEL.to_string()),
            config::get_str(chat::SYSTEM_PROMPT_CONFIG)
                .unwrap_or_else(|| chat::DEFAULT_SYSTEM_PROMPT.to_string()),
            chat::endpoint(
                &config::get_str(chat::BASE_URL_CONFIG)
                    .unwrap_or_else(|| chat::DEFAULT_BASE_URL.to_string()),
            ),
        );
        let Some(chat) = self.chat.as_mut() else {
            return;
        };
        let Some(key) = self.ai_key.clone() else {
            chat.chat.finish(Err(
                "还没有设置 API Key：把它写进配置文件的 ai_api_key，重启后生效。".to_string(),
            ));
            chat.redraw();
            return;
        };
        let body = chat.chat.request_body(&model, &system_prompt);
        self.chat_request += 1;
        let request = self.chat_request;
        chat.redraw();
        log::info!("AI 对话：发送「{prompt}」");
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let headers = [(
                "Authorization".to_string(),
                format!("Bearer {}", key.trim()),
            )];
            let outcome = crate::http::post_json_stream(&base_url, &headers, &body, &mut |line| {
                if let chat::StreamEvent::Delta(text) = chat::parse_stream_line(line) {
                    let _ = proxy.send_event(UserEvent::ChatDelta { request, text });
                }
            });
            let result = match outcome {
                Ok(_) => Ok(()),
                Err(crate::http::Error::Rejected { status, body }) => {
                    Err(chat::error_message(status, &body))
                }
                Err(e) => Err(e.to_string()),
            };
            let _ = proxy.send_event(UserEvent::ChatDone { request, result });
        });
    }

    /// 在后台查一次 `DeepSeek` 余额；没设 key 时只在手动查的时候说明怎么设
    fn fetch_balance(&mut self, manual: bool) {
        let Some(key) = self.deepseek_key.clone() else {
            if manual {
                log::info!("没有设置 DeepSeek 的 API Key");
                self.notify("还没有设置 DeepSeek 的 API Key：把它写进配置文件的 deepseek_api_key，重启后生效。".to_string());
            }
            return;
        };
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = balance::fetch_from(balance::BALANCE_API, &key).map_err(|e| e.to_string());
            let _ = proxy.send_event(UserEvent::BalanceChecked { manual, result });
        });
    }

    /// 启动后查一次余额，之后按 config `balance_refresh_minutes` 的间隔自动查，设成 0 就不自动查
    fn auto_refresh_balance(&mut self, now: Instant) {
        let minutes =
            config::get_i64("balance_refresh_minutes").unwrap_or(balance::DEFAULT_REFRESH_MINUTES);
        let due = self.balance_check_at.is_none_or(|last| {
            now.duration_since(last).as_secs() >= u64::try_from(minutes).unwrap_or(0) * 60
        });
        if minutes > 0 && self.deepseek_key.is_some() && due {
            self.balance_check_at = Some(now);
            self.fetch_balance(false);
        }
    }

    /// 余额查询的结果：气泡报金额，并按余额播一段对应的动画；查不到只在手动查时提示
    fn on_balance_checked(&mut self, manual: bool, result: Result<Option<f64>, String>) {
        let balance = match result {
            Ok(Some(balance)) => balance,
            Ok(None) => {
                log::info!("DeepSeek 账户不可用");
                if manual {
                    self.notify("DeepSeek 账户当前不可用，查不到余额。".to_string());
                }
                return;
            }
            Err(e) => {
                log::warn!("余额查询失败：{e}");
                if manual {
                    self.notify(format!("余额查询失败：{e}"));
                }
                return;
            }
        };
        log::info!("{}", balance::line(balance));
        let clip = balance::clip_for(balance);
        let speaker = self
            .menu_target
            .filter(|id| self.pets.iter().any(|p| p.id() == *id))
            .or_else(|| self.pets.first().map(window::PetWindow::id));
        let Some(pet) = self.pets.iter_mut().find(|p| Some(p.id()) == speaker) else {
            return;
        };
        let speaker = pet.id();
        pet.trigger_clip(clip);
        self.show_bubble(
            speaker,
            crate::bubble::BubbleContent {
                media: crate::bubble::BubbleMedia::Text(balance::line(balance)),
                duration_secs: balance::BALANCE_SECS,
                priority: crate::bubble::Priority::Normal,
            },
        );
    }

    /// 在后台查一次天气：位置用 config 里写死的，没写就按 IP 定位
    fn fetch_weather(&mut self, manual: bool) {
        let fixed = weather::location_from_config(
            config::get_f64("weather_lat"),
            config::get_f64("weather_lon"),
            config::get_str("weather_city"),
        );
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let place = match fixed {
                    Some(place) => place,
                    None => weather::fetch_location_from(weather::LOCATION_API)?,
                };
                let weather =
                    weather::fetch_weather_from(&weather::weather_url(place.lat, place.lon))?;
                Ok::<_, crate::http::Error>((place.city, weather))
            })();
            let result = result.map_err(|e| e.to_string());
            let _ = proxy.send_event(UserEvent::WeatherChecked { manual, result });
        });
    }

    /// 到了早上报天气的点就查一次；查不到只记日志
    fn auto_report_weather(
        &mut self,
        last: Option<&jiff::ZonedDateTime>,
        now: &jiff::ZonedDateTime,
    ) {
        if !self.weather_timer.due(last, now) {
            return;
        }
        self.weather_timer.reschedule(now);
        if config::get_bool("show_weather").unwrap_or(true) {
            self.fetch_weather(false);
        }
    }

    /// 启动后查一次更新，之后按间隔自动查；上一次还没回来就不重复发。config `check_updates` 关掉就完全不查
    fn auto_check_update(&mut self, now: Instant) {
        let due = self
            .last_update_check
            .is_none_or(|last| now.duration_since(last).as_secs() >= updates::CHECK_INTERVAL_SECS);
        if due && !self.update_in_flight && config::get_bool("check_updates").unwrap_or(true) {
            self.last_update_check = Some(now);
            self.check_for_update(false);
        }
    }

    /// 在后台查一次最新版本，结果经事件循环回来后再出气泡。`manual` 为真是用户点的菜单，有新版本时会顺带打开下载页
    fn check_for_update(&mut self, manual: bool) {
        self.update_in_flight = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = updates::fetch_from(updates::RELEASES_API).map_err(|e| e.to_string());
            let _ = proxy.send_event(UserEvent::UpdateChecked { manual, result });
        });
    }

    /// 更新检查的结果：有新版本就说一声，没网之类失败只在手动查时提示
    fn on_update_checked(&mut self, manual: bool, result: Result<updates::Latest, String>) {
        self.update_in_flight = false;
        let speaker = self
            .menu_target
            .filter(|id| self.pets.iter().any(|p| p.id() == *id))
            .or_else(|| self.pets.first().map(window::PetWindow::id));
        let announce = |this: &mut Self, text: String, secs: f64| {
            log::info!("更新检查：{text}");
            if let Some(pet) = speaker {
                this.show_bubble(
                    pet,
                    crate::bubble::BubbleContent {
                        media: crate::bubble::BubbleMedia::Text(text),
                        duration_secs: secs,
                        priority: crate::bubble::Priority::High,
                    },
                );
            }
        };
        let latest = match result {
            Ok(latest) => latest,
            Err(e) => {
                log::warn!("更新检查失败：{e}");
                if manual {
                    announce(self, format!("检查更新失败：{e}"), 0.0);
                }
                return;
            }
        };
        let dismissed = config::get_str("update_dismissed_version");
        if updates::should_announce(&latest.tag, updates::CURRENT_VERSION, dismissed.as_deref()) {
            announce(self, updates::notice(&latest), updates::NOTICE_SECS);
            if manual {
                platform::open_url(&latest.url);
            }
        } else if manual {
            announce(self, updates::up_to_date(updates::CURRENT_VERSION), 0.0);
        } else {
            log::info!("已是最新版本 v{}", updates::CURRENT_VERSION);
        }
    }

    /// 抽今天的签：右键菜单落在哪只宠物身上就由它来报，没有目标时由第一只报
    fn report_daily_lot(&mut self) {
        let is_alive = |id: WindowId| self.pets.iter().any(|p| p.id() == id);
        let Some(speaker) = self
            .menu_target
            .filter(|id| is_alive(*id))
            .or_else(|| self.pets.first().map(window::PetWindow::id))
        else {
            log::info!("没有宠物在场上，这支签抽不出来");
            return;
        };
        let key = divination::day_key(&jiff::ZonedDateTime::now());
        let Some(lot) = divination::lot_for(&key) else {
            return;
        };
        let text = divination::compose(lot);
        log::info!("每日一签：{}·{}", lot.rank, lot.title);
        crate::tts::speak(&text);
        self.show_bubble(
            speaker,
            crate::bubble::BubbleContent {
                media: crate::bubble::BubbleMedia::Text(text),
                duration_secs: 0.0,
                priority: crate::bubble::Priority::High,
            },
        );
    }

    /// 定时功能的统一检查：以上一次检查到这次检查之间到期的为准，错过的不补发。第一次检查只记时刻
    fn fire_reminders(&mut self) {
        let now = jiff::ZonedDateTime::now();
        let last = self.last_tick.replace(now.clone());
        self.remind_todos(last.as_ref(), &now);
        self.remind_festivals(last.as_ref(), &now);
        self.chime(last.as_ref(), &now);
        self.auto_report_weather(last.as_ref(), &now);
    }

    /// 跨过一个整点就报一次时：朗读，并在第一只宠物头上出气泡（没有宠物时只朗读）
    fn chime(&mut self, last: Option<&jiff::ZonedDateTime>, now: &jiff::ZonedDateTime) {
        if !self.chime_timer.due(last, now) {
            return;
        }
        self.chime_timer.reschedule(now);
        if !config::get_bool(chime::ENABLED_KEY).unwrap_or(false) {
            return;
        }
        // 两次检查之间跨过的那个整点一定落在现在这个钟点里
        let hour = chime::hour_of(now);
        let line = chime::line(hour);
        log::info!("整点报时：{line}");
        crate::tts::speak(&line);
        if let Some(speaker) = self.pets.first().map(window::PetWindow::id) {
            self.show_bubble(
                speaker,
                crate::bubble::BubbleContent {
                    media: crate::bubble::BubbleMedia::Text(line),
                    duration_secs: chime::CHIME_SECS,
                    priority: crate::bubble::Priority::High,
                },
            );
        }
    }

    /// 到了早上的点就看今天有哪些节日，有就逐个说一句祝福；提醒关着或没有宠物可以说话时，这一轮直接跳过不补
    fn remind_festivals(&mut self, last: Option<&jiff::ZonedDateTime>, now: &jiff::ZonedDateTime) {
        if !self.festival_timer.due(last, now) {
            return;
        }
        self.festival_timer.reschedule(now);
        if !config::get_bool("festival_reminders").unwrap_or(true) {
            return;
        }
        let Some(speaker) = self.pets.first().map(window::PetWindow::id) else {
            return;
        };
        let today = festival::festivals_on(now.date(), &self.custom_festivals);
        for f in today {
            let line = festival::greeting(&f.name);
            log::info!("节日提醒：{}", f.name);
            crate::tts::speak(&line);
            self.show_bubble(
                speaker,
                crate::bubble::BubbleContent {
                    media: crate::bubble::BubbleMedia::Text(line),
                    duration_secs: 0.0,
                    priority: crate::bubble::Priority::Normal,
                },
            );
        }
    }

    /// 到点的待办逐条提醒（气泡 + 朗读）并从配置里移除；提醒关着、没有待办或没有宠物可以说话时不动待办。
    /// `last` 为 `None` 表示这是启动后的第一次检查，此时什么都不触发
    fn remind_todos(&mut self, last: Option<&jiff::ZonedDateTime>, now: &jiff::ZonedDateTime) {
        let Some(last) = last else {
            return;
        };
        if self.todos.is_empty() || !config::get_bool("todo_reminders").unwrap_or(true) {
            return;
        }
        let Some(speaker) = self.pets.first().map(window::PetWindow::id) else {
            return;
        };
        let due = todo::take_due(&mut self.todos, last, now);
        if due.is_empty() {
            return;
        }
        config::set("todos", todo::to_value(&self.todos));
        for text in due {
            let line = todo::reminder_line(&text);
            log::info!("待办提醒：{text}");
            // 朗读与否跟随「朗读台词」开关，未开时只出气泡
            crate::tts::speak(&line);
            self.show_bubble(
                speaker,
                crate::bubble::BubbleContent {
                    media: crate::bubble::BubbleMedia::Text(line),
                    duration_secs: todo::REMINDER_SECS,
                    priority: crate::bubble::Priority::High,
                },
            );
        }
    }

    /// 天气查询的结果：用气泡报出来并朗读；查不到只在手动查时提示
    fn on_weather_checked(
        &mut self,
        manual: bool,
        result: Result<(String, weather::Weather), String>,
    ) {
        match result {
            Ok((place, weather)) => {
                let text = weather::report(&weather, &place);
                log::info!("天气：{}", text.lines().next().unwrap_or_default());
                crate::tts::speak(&text);
                if let Some(pet) = self.pets.first().map(window::PetWindow::id) {
                    self.show_bubble(
                        pet,
                        crate::bubble::BubbleContent {
                            media: crate::bubble::BubbleMedia::Text(text),
                            duration_secs: weather::WEATHER_SECS,
                            priority: crate::bubble::Priority::Normal,
                        },
                    );
                }
            }
            Err(e) => {
                log::warn!("天气查询失败：{e}");
                if manual {
                    self.notify(format!("天气查询失败：{e}"));
                }
            }
        }
    }

    /// 右键菜单落在哪只宠物身上就由它说，没有目标时由第一只说；一句短话，用默认时长
    fn notify(&mut self, text: String) {
        let speaker = self
            .menu_target
            .filter(|id| self.pets.iter().any(|p| p.id() == *id))
            .or_else(|| self.pets.first().map(window::PetWindow::id));
        if let Some(pet) = speaker {
            self.show_bubble(
                pet,
                crate::bubble::BubbleContent {
                    media: crate::bubble::BubbleMedia::Text(text),
                    duration_secs: 0.0,
                    priority: crate::bubble::Priority::High,
                },
            );
        }
    }

    /// 气泡统一入口：消息入队，当前气泡关闭后由事件循环按优先级取出显示
    fn show_bubble(&mut self, pet_id: WindowId, content: crate::bubble::BubbleContent) {
        self.bubble_queue.push(content.priority, (pet_id, content));
    }

    /// 窗口状态进物理世界、解算、结果写回（与宠物列表同下标对齐）
    fn step_physics(&mut self, now: Instant) {
        let dt = now
            .duration_since(self.last_phys_at)
            .as_secs_f64()
            .min(0.05);
        self.last_phys_at = now;
        for (pet, body) in self.pets.iter_mut().zip(self.physics.pets.iter_mut()) {
            pet.sync_body_out(body);
        }
        self.physics.step(dt);
        for (pet, body) in self.pets.iter_mut().zip(self.physics.pets.iter_mut()) {
            pet.apply_body(body);
        }
    }

    /// 位置记忆的定期维护（两秒节流）：等待中的显示器一旦上线就把宠物挪回去；位置快照有变化才写入存档
    fn maintain_positions(&mut self, event_loop: &ActiveEventLoop, now: Instant) {
        if now.duration_since(self.last_pos_check) < Duration::from_secs(2) {
            return;
        }
        self.last_pos_check = now;

        if !self.pending_restore.is_empty() {
            let monitors: Vec<_> = event_loop.available_monitors().collect();
            let online: Vec<String> = monitors.iter().map(fingerprint_of).collect();
            self.pending_restore.retain(|p| {
                let Some(i) = online.iter().position(|f| *f == p.pos.monitor) else {
                    return true; // 还没上线，继续等
                };
                if let Some(pet) = self.pets.iter().find(|w| w.id() == p.pet) {
                    pet.move_to_monitor(&monitors[i], p.pos.x, p.pos.y);
                    log::info!("目标显示器已上线，恢复宠物位置：{}", p.pos.monitor);
                }
                false // 已恢复（或窗口已关闭）
            });
        }

        self.save_positions();
    }

    /// 把位置快照写入存档；还在等待显示器的宠物跳过，内容没变不重写
    fn save_positions(&mut self) {
        let saved = positions::filter_saved(&self.position_snapshot(), &self.waiting_restores());
        let value = positions::to_value(&saved);
        let json = value.to_string();
        if json != self.last_saved_positions {
            self.last_saved_positions = json;
            config::set("pet_positions", value);
        }
        self.save_pet_settings();
    }

    /// 目标显示器还没上线、落在临时坐标上的那些宠物
    fn waiting_restores(&self) -> Vec<WindowId> {
        self.pending_restore.iter().map(|p| p.pet).collect()
    }

    fn position_snapshot(&self) -> Vec<(WindowId, positions::PetPos)> {
        self.pets
            .iter()
            .filter_map(|pet| pet.position_snapshot().map(|p| (pet.id(), p)))
            .collect()
    }

    /// 每只宠物的设置按 `pet_positions` 的同一个顺序与筛选存档，两份存档的下标才对得上
    fn save_pet_settings(&self) {
        let waiting = self.waiting_restores();
        let saved: Vec<_> = self
            .pets
            .iter()
            .zip(&self.pet_settings)
            // 没有可用坐标的、等着挪显示器的，与位置存档一样不写
            .filter(|(pet, _)| pet.position_snapshot().is_some() && !waiting.contains(&pet.id()))
            .map(|(_, settings)| settings.clone())
            .collect();
        config::set(pet_settings::KEY, pet_settings::list_to_value(&saved));
    }
}

/// 角色的资产目录：内置角色用仓库里的 assets，外部角色放在系统的角色目录下
fn entry_root(char_id: &str) -> Option<std::path::PathBuf> {
    if char_id == character::BUILTIN_CHARACTER_ID {
        return Some(assets::locate_assets_root());
    }
    let root = character::external_characters_root().join(char_id);
    root.join("frames").is_dir().then_some(root)
}

/// 构建标识：版本 + profile + commit 短哈希（哈希由 build.rs 从 git 注入）
pub fn build_info() -> String {
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    format!(
        "v{} {} ({})",
        env!("CARGO_PKG_VERSION"),
        profile,
        env!("DS_PET_BUILD_COMMIT")
    )
}

#[allow(clippy::too_many_lines)]
fn main() {
    match logging::init() {
        Some(path) => log::info!("日志文件：{}", path.display()),
        None => eprintln!("日志初始化失败，仅输出到 stderr"),
    }
    // 启动时就加载配置，坏文件尽早暴露
    log::info!("配置文件：{}", config::init().display());
    audio::init();
    tts::init();

    let builtin_root = assets::locate_assets_root();
    let characters: Vec<character::Character> =
        character::discover_characters(&builtin_root, &character::external_characters_root());
    // 优先用上次选择的角色；它已不存在时回退到内置角色
    let remembered = config::get_str("character");
    let current = remembered
        .as_deref()
        .filter(|id| characters.iter().any(|c| c.id == *id))
        .map_or_else(
            || character::BUILTIN_CHARACTER_ID.to_string(),
            str::to_string,
        );
    let root = characters
        .iter()
        .find(|c| c.id == current)
        .map(|c| c.root.clone())
        .unwrap_or(builtin_root);
    let entries: Vec<CharacterEntry> = characters
        .iter()
        .map(|c| CharacterEntry {
            id: c.id.clone(),
            display_name: c.meta.display_name.clone(),
        })
        .collect();
    let lib = match Library::load(&root) {
        Ok(l) => Arc::new(l),
        Err(e) => {
            eprintln!("资产加载失败：{e}\n先运行 scripts/preprocess_assets.sh 生成帧资产");
            std::process::exit(1);
        }
    };

    #[cfg(target_os = "macos")]
    let event_loop = {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        EventLoop::<UserEvent>::with_user_event()
            .with_activation_policy(ActivationPolicy::Accessory)
            .build()
            .expect("事件循环创建失败")
    };
    #[cfg(not(target_os = "macos"))]
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .expect("事件循环创建失败");

    let proxy = event_loop.create_proxy();

    // Agent 联动：后台线程盯着各个打开了的事件文件，读到事件就送回主线程。每拍重新看一遍开关，菜单里改完就生效
    {
        let proxy = proxy.clone();
        std::thread::spawn(move || {
            let mut tails: std::collections::HashMap<String, agent_link::Tail> =
                std::collections::HashMap::new();
            loop {
                std::thread::sleep(AGENT_POLL_INTERVAL);
                for agent in agent_link::agents() {
                    if !agent_link::is_enabled(&agent.key) {
                        // 关着的时候不盯着；再打开时当作新文件从头对上
                        tails.remove(&agent.key);
                        continue;
                    }
                    let tail = tails.entry(agent.key.clone()).or_default();
                    match tail.poll(&agent.path) {
                        Ok(events) => {
                            for event in events {
                                let _ = proxy.send_event(UserEvent::AgentEvent {
                                    key: agent.key.clone(),
                                    name: agent.name.clone(),
                                    event,
                                });
                            }
                        }
                        // 文件还不存在是常态，等它出现
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => log::debug!("读取 {} 的事件文件失败：{e}", agent.name),
                    }
                }
            }
        });
    }

    // 读系统钥匙串、把配置里明文写着的 API Key 搬进去：可能弹出系统的授权框，放到后台线程，不挡界面
    {
        let proxy = proxy.clone();
        std::thread::spawn(move || {
            let deepseek = secrets::key_for_this_run(
                secrets::DEEPSEEK_ACCOUNT,
                secrets::DEEPSEEK_CONFIG_KEY,
                config::get_str(secrets::DEEPSEEK_CONFIG_KEY),
            );
            let ai = secrets::key_for_this_run(
                chat::KEY_ACCOUNT,
                chat::KEY_CONFIG,
                config::get_str(chat::KEY_CONFIG),
            );
            let _ = proxy.send_event(UserEvent::KeysLoaded { deepseek, ai });
        });
    }

    // Linux 上托盘与右键菜单由 GTK 承载，必须在构建菜单之前初始化
    #[cfg(all(unix, not(target_os = "macos")))]
    gtk::init().expect("GTK 初始化失败");

    autostart::cleanup_stale();
    let autostart_on = autostart::is_enabled();
    let settings = SettingsSnapshot::from_config();
    let ctx_menu = std::rc::Rc::new(
        build_context_menu(&lib, autostart_on, &entries, &current, &settings)
            .expect("右键菜单创建失败"),
    );
    let tray_menu =
        build_tray_menu(autostart_on, &entries, &current, &settings).expect("托盘菜单创建失败");
    let icon = lib
        .find_idle()
        .and_then(|id| lib.first_frame(&id))
        .map(|f| tray::tray_icon_from_frame(&f.0));
    let tray = if let Some(icon) = icon {
        build_tray(tray_menu, icon)
            .inspect_err(|e| log::error!("托盘创建失败：{e}"))
            .ok()
    } else {
        log::error!("托盘图标生成失败");
        None
    };

    // 常驻的 idle `ClipFrames`（持强引用防缓存驱逐）
    let idle_clip = lib.find_idle();
    let idle_frames = idle_clip
        .as_ref()
        .and_then(|id| lib.get_or_load(id, clip_loader(&proxy)));

    let gpu = Arc::new(
        render::Gpu::new(event_loop.owned_display_handle()).expect("GPU 上下文初始化失败"),
    );
    let mut app = App {
        lib,
        characters: entries,
        current_character: current,
        pets_hidden: false,
        fullscreen_check_at: Instant::now(),
        topmost_check_at: None,
        bubble: None,
        bubble_queue: crate::bubble::BubbleQueue::new(),
        gpu,
        proxy,
        pets: Vec::new(),
        // 边界依赖显示器信息，resumed 首次回调时补上真实值
        physics: physics::World::new(physics::Bounds {
            width: 0.0,
            height: 0.0,
        }),
        last_phys_at: Instant::now(),
        restore_queue: config::get("pet_positions")
            .as_ref()
            .map_or_default(positions::from_value)
            .into(),
        pending_restore: Vec::new(),
        pet_settings: Vec::new(),
        saved_settings: config::get(pet_settings::KEY)
            .as_ref()
            .map_or_else(Vec::new, pet_settings::list_from_value)
            .into(),
        last_saved_positions: String::new(),
        todos: todo::todos_from_value(config::get("todos").as_ref()),
        last_tick: None,
        festival_timer: schedule::Timer::new(
            jiff::tz::TimeZone::system(),
            schedule::Rule::Daily {
                hour: festival::GREETING_HOUR,
                minute: 0,
            },
            &jiff::ZonedDateTime::now(),
        ),
        custom_festivals: festival::custom_from_value(config::get("custom_festivals").as_ref()),
        last_update_check: None,
        deepseek_key: None,
        ai_key: None,
        chat: None,
        chat_request: 0,
        screen_watch_at: None,
        balance_check_at: None,
        update_in_flight: false,
        weather_timer: schedule::Timer::new(
            jiff::tz::TimeZone::system(),
            schedule::Rule::Daily {
                hour: weather::REPORT_HOUR,
                minute: 0,
            },
            &jiff::ZonedDateTime::now(),
        ),
        chime_timer: schedule::Timer::new(
            jiff::tz::TimeZone::system(),
            schedule::Rule::Hourly,
            &jiff::ZonedDateTime::now(),
        ),
        last_pos_check: Instant::now(),
        ctx_menu,
        tray,
        menu_target: None,
        agent_states: std::collections::HashMap::new(),
        spawned_initial: false,
        idle_clip,
        idle_frames,
    };

    log::info!("桌宠启动（{} 个 clip 就绪）", app.lib.clips().len());
    if let Err(e) = event_loop.run_app(&mut app) {
        log::error!("事件循环异常退出：{e:?}");
        std::process::exit(1);
    }
    log::info!("桌宠退出");
}

#[cfg(test)]
#[allow(unsafe_code)] // 测试内修改进程环境变量（edition 2024 要求 unsafe 块）
mod tests {
    use super::*;

    /// 递归收集菜单定义里的全部菜单项 id（含子菜单）
    fn collect_ids<'a>(defs: &'a [MenuItemDef], ids: &mut Vec<&'a str>) {
        for def in defs {
            match def {
                MenuItemDef::Item { id, .. } | MenuItemDef::Check { id, .. } => ids.push(id),
                MenuItemDef::Submenu { children, .. } => collect_ids(children, ids),
            }
        }
    }

    #[test]
    fn menu_ids_unique_and_nonempty() {
        for defs in [
            base_context_defs(true, &snap()),
            tray_menu_defs(false, &[], "shenshen", &snap()),
        ] {
            let mut ids = Vec::new();
            collect_ids(&defs, &mut ids);
            assert_ne!(ids, [] as [&'static str; 0]);
            assert!(ids.iter().all(|i| !i.is_empty()), "id 不能为空：{ids:?}");
            let mut sorted = ids.clone();
            sorted.sort_unstable();
            let before = sorted.len();
            sorted.dedup();
            assert_eq!(sorted.len(), before, "表内 id 必须唯一：{ids:?}");
        }
    }

    #[test]
    fn menus_match_previous_structure() {
        let ctx_defs = base_context_defs(false, &snap());
        let mut ctx = Vec::new();
        collect_ids(&ctx_defs, &mut ctx);
        let tray_defs = tray_menu_defs(false, &[], "shenshen", &snap());
        let mut tray = Vec::new();
        collect_ids(&tray_defs, &mut tray);
        // 顶层：右键十六项、托盘十三项（都含新增、自启、检查更新、天气、余额、对话、屏幕工具与设置，只有右键含关闭这只与回旋）；这里统计的是全部层级，「设置」子树贡献 46 项（不透明度 10 + 速率 5 + 3 开关 + 声音 12 + 说话 9 + 玩法 6 + 提醒 4 + AI 1）
        assert_eq!(ctx.len(), 65);
        assert_eq!(tray.len(), 62);
        assert!(ctx.contains(&MENU_CLOSE));
        assert!(!tray.contains(&MENU_CLOSE));
        for id in [MENU_NEW, MENU_LOGS, MENU_EXIT] {
            assert!(ctx.contains(&id) && tray.contains(&id), "公共项缺失：{id}");
        }
    }

    #[test]
    fn submenu_and_check_defs_traversable() {
        let nested = vec![MenuItemDef::Submenu {
            label: "设置".to_string(),
            children: vec![
                MenuItemDef::Check {
                    id: "app.check".to_string(),
                    label: "开关".to_string(),
                    checked: true,
                },
                MenuItemDef::Item {
                    id: "app.sub".to_string(),
                    label: "子项".to_string(),
                },
            ],
        }];
        let mut ids = Vec::new();
        collect_ids(&nested, &mut ids);
        assert_eq!(ids, vec!["app.check", "app.sub"]);
    }

    #[test]
    fn build_info_contains_version_and_hash() {
        let info = build_info();
        assert!(info.starts_with('v'), "以 v 开头：{info}");
        assert!(
            info.contains("release") || info.contains("debug"),
            "包含构建 profile：{info}"
        );
        assert!(info.ends_with(')'), "以哈希括号结尾：{info}");
        let hash = info
            .trim_start_matches('v')
            .rsplit(" (")
            .next()
            .unwrap()
            .trim_end_matches(')');
        assert!(
            hash == "unknown" || hash.chars().all(|c| c.is_ascii_hexdigit()),
            "哈希合法：{info}"
        );
    }

    #[test]
    fn position_env_parsing() {
        unsafe {
            std::env::set_var("DS_PET_POS", "300,400.5");
        }
        assert_eq!(parse_pos_env(), Some((300.0, 400.5)));
        unsafe {
            std::env::set_var("DS_PET_POS", "300");
        }
        assert_eq!(parse_pos_env(), None); // 缺少 y
        unsafe {
            std::env::set_var("DS_PET_POS", "a,b");
        }
        assert_eq!(parse_pos_env(), None); // 非数字
        unsafe {
            std::env::remove_var("DS_PET_POS");
        }
        assert_eq!(parse_pos_env(), None);
    }

    #[test]
    fn custom_commands_go_right_before_exit() {
        let mut defs = vec![item("a", "甲"), item(MENU_EXIT, "退出")];
        insert_custom_commands(&mut defs);
        // 测试进程没有 config，没有自定义命令，结构不变；空菜单也不会插出错位
        assert_eq!(all_ids(&defs), vec!["a", MENU_EXIT]);
        let mut empty: Vec<MenuItemDef> = Vec::new();
        insert_custom_commands(&mut empty);
        assert!(empty.is_empty());
    }

    /// 把一份菜单定义里所有层级的 ID 与显示文字摊平
    fn all_labels(defs: &[MenuItemDef]) -> Vec<(String, String)> {
        fn walk(defs: &[MenuItemDef], out: &mut Vec<(String, String)>) {
            for def in defs {
                match def {
                    MenuItemDef::Item { id, label } | MenuItemDef::Check { id, label, .. } => {
                        out.push((id.clone(), label.clone()));
                    }
                    MenuItemDef::Submenu { children, .. } => walk(children, out),
                }
            }
        }
        let mut out = Vec::new();
        walk(defs, &mut out);
        out
    }

    /// 把一份菜单定义里所有层级的 ID 摊平
    fn all_ids(defs: &[MenuItemDef]) -> Vec<String> {
        fn walk(defs: &[MenuItemDef], out: &mut Vec<String>) {
            for def in defs {
                match def {
                    MenuItemDef::Item { id, .. } | MenuItemDef::Check { id, .. } => {
                        out.push(id.clone());
                    }
                    MenuItemDef::Submenu { children, .. } => walk(children, out),
                }
            }
        }
        let mut out = Vec::new();
        walk(defs, &mut out);
        out
    }

    #[test]
    fn context_settings_target_one_pet_and_tray_settings_are_global() {
        let one = [char_entry("shenshen", "shenshen")];
        let ctx = all_ids(&context_menu_defs(&[], false, &one, "shenshen", &snap()));
        let tray = all_ids(&tray_menu_defs(false, &one, "shenshen", &snap()));
        // 两处菜单的设置项一一对应，只有前缀不同
        let ctx_settings: Vec<_> = ctx
            .iter()
            .filter_map(|id| id.strip_prefix(MENU_PET_SET_PREFIX))
            .collect();
        let tray_settings: Vec<_> = tray
            .iter()
            .filter_map(|id| id.strip_prefix(MENU_SET_PREFIX))
            .collect();
        assert_eq!(ctx_settings, tray_settings);
        assert!(ctx_settings.contains(&"lock") && ctx_settings.contains(&"opacity.70"));
        assert!(!ctx.iter().any(|id| id.starts_with(MENU_SET_PREFIX)));
        assert!(!tray.iter().any(|id| id.starts_with(MENU_PET_SET_PREFIX)));
    }

    #[test]
    fn snapshot_marks_the_levels_of_one_pet() {
        let pet = pet_settings::PetSettings {
            opacity: 0.6,
            speed: 1.25,
            lock: true,
            shift_only: true,
            power_save_idle_secs: pet_settings::POWER_ON_SECS,
            throw_strength: physics::THROW_LEVELS[2].1,
        };
        let snap = SettingsSnapshot::from_config().with_pet(&pet);
        let MenuItemDef::Submenu { children, .. } = settings_submenu(MENU_PET_SET_PREFIX, &snap)
        else {
            panic!("设置不是子菜单");
        };
        let ids = all_ids(&children);
        for id in ["pet.set.opacity.60", "pet.set.speed.125"] {
            assert!(ids.iter().any(|have| have == id), "{id}");
        }
        // 档位的标记只有一处；开关按这一只的值勾选
        let marked = all_labels(&children)
            .iter()
            .filter(|(id, label)| id.starts_with("pet.set.opacity.") && label.starts_with("✓"))
            .count();
        assert_eq!(marked, 1);
        let MenuItemDef::Check { id, checked, .. } = &children[2] else {
            panic!("第三项不是开关");
        };
        assert_eq!(id, "pet.set.lock");
        assert!(*checked);
    }

    fn snap() -> SettingsSnapshot {
        SettingsSnapshot {
            opacity: 1.0,
            speed: 1.0,
            lock: false,
            shift_only: false,
            power_on: false,
            sound_on: true,
            volume: 100,
            tts_on: false,
            idle_level: 1,
            click_talk_on: true,
            click_chance_level: 1,
            image_chance_level: 1,
            image_scale_level: 1,
            throw_level: 1,
            todo_on: true,
            festival_on: true,
            chime_on: false,
            weather_on: true,
            explain_on: false,
        }
    }

    fn char_entry(id: &str, name: &str) -> CharacterEntry {
        CharacterEntry {
            id: id.to_string(),
            display_name: name.to_string(),
        }
    }

    #[test]
    fn character_submenu_only_with_multiple() {
        // 单角色不出现子菜单，结构不变（右键 14 项、托盘 11 项，都含自启、检查更新、天气、余额、对话、屏幕工具与设置）
        let one = [char_entry("shenshen", "shenshen")];
        assert_eq!(
            context_menu_defs(&[], false, &one, "shenshen", &snap()).len(),
            14
        );
        assert_eq!(tray_menu_defs(false, &one, "shenshen", &snap()).len(), 11);
        // 双角色：在「退出」前插入「角色」子菜单，当前角色的一项带「✓」前缀
        let two = [
            char_entry("shenshen", "申申"),
            char_entry("test", "测试角色"),
        ];
        let defs = context_menu_defs(&[], false, &two, "test", &snap());
        // 顺序：新增/隐藏/关闭/黄金回旋/每日一签/日志/检查更新/今天天气/查询余额/AI 对话/屏幕工具/自启/设置/角色/退出
        let MenuItemDef::Submenu { label, children } = &defs[13] else {
            panic!("第十四项应为角色子菜单");
        };
        assert_eq!(label, "角色");
        assert_eq!(children.len(), 2);
        let MenuItemDef::Item { id, label } = &children[0] else {
            panic!("角色子项应为普通项");
        };
        assert_eq!(id, "app.char.shenshen");
        assert_eq!(label, "申申");
        let MenuItemDef::Item { label, .. } = &children[1] else {
            unreachable!();
        };
        assert_eq!(label, "✓ 测试角色");
        assert_eq!(defs.len(), 15);
    }

    #[test]
    fn settings_submenu_marks_current_levels() {
        let mut sn = snap();
        sn.opacity = 0.7;
        sn.speed = 1.5;
        sn.lock = true;
        let MenuItemDef::Submenu { children, .. } = settings_submenu(MENU_SET_PREFIX, &sn) else {
            unreachable!();
        };
        // 前两级是档位子菜单，后三个是开关
        let MenuItemDef::Submenu {
            children: opacity_items,
            ..
        } = &children[0]
        else {
            unreachable!();
        };
        let MenuItemDef::Item { id, label } = &opacity_items[3] else {
            unreachable!();
        };
        assert_eq!(id, "app.set.opacity.70");
        assert_eq!(label, "✓ 70%");
        let MenuItemDef::Item { label, .. } = &opacity_items[0] else {
            unreachable!();
        };
        assert_eq!(label, "100%");
        let MenuItemDef::Submenu {
            children: speed_items,
            ..
        } = &children[1]
        else {
            unreachable!();
        };
        let MenuItemDef::Item { id, label, .. } = &speed_items[2] else {
            unreachable!();
        };
        assert_eq!(id, "app.set.speed.150");
        assert_eq!(label, "✓ 150%");
        let MenuItemDef::Check { id, checked, .. } = &children[2] else {
            unreachable!();
        };
        assert_eq!(id, "app.set.lock");
        assert!(*checked);
    }

    #[test]
    fn remembered_character_falls_back_to_builtin() {
        // 决策逻辑与启动处一致：记住的角色不在列表内时回退到内置角色
        let ids = ["shenshen".to_string()];
        let remembered = Some("gone".to_string());
        let current = remembered
            .as_deref()
            .filter(|id| ids.iter().any(|c| c == *id))
            .map_or_else(
                || character::BUILTIN_CHARACTER_ID.to_string(),
                str::to_string,
            );
        assert_eq!(current, character::BUILTIN_CHARACTER_ID);
    }

    #[test]
    fn events_subcategories_dedup_and_sort() {
        let ids = [
            ClipId(std::sync::Arc::from("events/balance/余额-分文不剩")),
            ClipId(std::sync::Arc::from("events/balance/余额-数金皱眉")),
            ClipId(std::sync::Arc::from("events/喝水")),
        ];
        // 直接放在 events/ 下的「喝水」不算子分类
        assert_eq!(events_subcategories_of(&ids), vec!["balance".to_string()]);
        assert_eq!(events_subcategories_of(&[]), Vec::<String>::new());
    }

    #[test]
    fn anim_submenu_appends_and_prefixes() {
        let defs = context_menu_defs(&["balance".to_string()], false, &[], "shenshen", &snap());
        // 右键菜单的十四项之上插入「动画」子菜单
        assert_eq!(defs.len(), 15);
        let MenuItemDef::Submenu { label, children } = &defs[2] else {
            panic!("第三项应为动画子菜单");
        };
        assert_eq!(label, "动画");
        let MenuItemDef::Item { id, label } = &children[0] else {
            panic!("动画子菜单的子项应为普通项");
        };
        assert_eq!(id, "app.anim.events/balance");
        assert_eq!(label, "balance");
        // 没有子分类时不追加
        assert_eq!(
            context_menu_defs(&[], false, &[], "shenshen", &snap()).len(),
            14
        );
    }

    /// 测试线程里创建不了 muda 的 Menu，用它代替真菜单，把添加进来的勾选项逐个记下 ID、能否点击和是否勾选
    struct CheckRecorder(std::cell::RefCell<Vec<RecordedCheck>>);

    #[derive(Debug, PartialEq)]
    struct RecordedCheck {
        id: String,
        enabled: bool,
        checked: bool,
    }

    impl AppendItem for CheckRecorder {
        fn append_item(&self, item: &dyn muda::IsMenuItem) -> muda::Result<()> {
            if let muda::MenuItemKind::Check(check) = item.kind() {
                self.0.borrow_mut().push(RecordedCheck {
                    id: check.id().as_ref().to_string(),
                    enabled: check.is_enabled(),
                    checked: check.is_checked(),
                });
            }
            Ok(())
        }
    }

    #[test]
    fn check_items_are_clickable_and_marked_only_when_on() {
        let defs = vec![
            check("off", "关", false),
            check("on", "开", true),
            item("plain", "隐藏桌宠"),
        ];
        let recorder = CheckRecorder(std::cell::RefCell::new(Vec::new()));
        append_defs(&recorder, &defs).unwrap();
        // 两个开关都要能点击，只有打开的那个显示为已勾选；「隐藏桌宠」不是勾选项，不会被记下
        assert_eq!(
            recorder.0.into_inner(),
            vec![
                RecordedCheck {
                    id: "off".to_string(),
                    enabled: true,
                    checked: false,
                },
                RecordedCheck {
                    id: "on".to_string(),
                    enabled: true,
                    checked: true,
                },
            ]
        );
    }

    /// 供测试逐个检查设置菜单里 ID 的形式：把菜单定义里的 ID 按类别收进两个列表，子菜单里也会找，`switches` 放勾选项的，`choices` 放其余菜单项的
    fn collect_settings_ids<'a>(
        def: &'a MenuItemDef,
        switches: &mut Vec<&'a str>,
        choices: &mut Vec<&'a str>,
    ) {
        match def {
            MenuItemDef::Check { id, .. } => switches.push(id),
            MenuItemDef::Item { id, .. } => choices.push(id),
            MenuItemDef::Submenu { children, .. } => {
                for child in children {
                    collect_settings_ids(child, switches, choices);
                }
            }
        }
    }

    #[test]
    fn settings_ids_split_into_name_and_level() {
        assert_eq!(split_setting_id("opacity.80"), ("opacity", "80"));
        assert_eq!(split_setting_id("lock"), ("lock", ""));

        // 菜单里的设置项分两类，ID 的形式不同：开关只有设置名，如 app.set.lock；不透明度、音量这类要从几个值里选一项的设置是「设置名.值」，如 app.set.opacity.80。
        // apply_setting 按这个形式解析两类 ID，这里逐个检查，确认菜单里没有格式不对的 ID
        let settings = settings_submenu(MENU_SET_PREFIX, &snap());
        let (mut switches, mut choices) = (Vec::new(), Vec::new());
        collect_settings_ids(&settings, &mut switches, &mut choices);
        assert!(switches.contains(&"app.set.lock") && choices.contains(&"app.set.opacity.100"));
        for id in switches {
            let rest = id.strip_prefix(MENU_SET_PREFIX).unwrap();
            assert_eq!(
                split_setting_id(rest),
                (rest, ""),
                "开关的 ID 应该只有设置名：{id}"
            );
        }
        for id in choices {
            let (name, value) = split_setting_id(id.strip_prefix(MENU_SET_PREFIX).unwrap());
            assert!(
                !name.is_empty() && !value.is_empty(),
                "ID 应该是「设置名.值」的形式：{id}"
            );
        }
    }
}
