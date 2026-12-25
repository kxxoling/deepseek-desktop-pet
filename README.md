# ds-pet — 跨平台桌宠（纯 Rust）

透明置顶窗口里的桌面宠物，逐像素合成、无黑底矩形。动画资产来自
[dsh-pet-indesktop](https://github.com/MerZlin/dsh-pet-indesktop)（MIT）。

## 功能

- 透明无边框置顶窗口，逐像素合成（单只 CPU ~2%，多开每只约 +40MB）
- 动画状态机：待机 / 单次片段 / 拖拽（含松手惯性）/ 行走（步幅曲线驱动，步态不打滑）
- 每 20–40s 随机事件：随机动画或自主溜达，屏幕边缘折返
- 交互：单击回应、双击多开（上限 8 只，各窗独立动画相位）、右键菜单、透明区域点击穿透（macOS）
- 托盘：全部窗口关闭后保活，可随时召回
- 日志落盘（含 panic 与 backtrace），菜单「打开日志文件夹」一键定位，可作为 issue 附件

## 构建与运行

```bash
git clone --recurse-submodules <repo-url> && cd ds-pet
scripts/preprocess_assets.sh
cargo run --release
```

预处理依赖 `ffmpeg` 与 `zstd`，可重复执行（跳过已完成片段）。
外部角色接入：`scripts/preprocess_assets.sh <character-videos-dir> <output-root>` 产出
`<output-root>/frames` 与 `<output-root>/meta`，放入系统的外部角色目录即可被识别
（macOS `~/Library/Application Support/ds-pet/characters/<id>/`）。并行度用环境变量
`JOBS` 控制（默认 8）。

调试环境变量：`DS_PET_POS=x,y`（首窗位置）、`DS_ALPHA`（`post`/`pre`/`auto`）、
`DS_PET_ASSETS`（资产目录）、`DS_PET_LOG_DIR`（日志目录）、
`DS_PET_CONFIG`（配置文件路径）、`RUST_LOG`。

## 配置

配置是一个 JSON 文件，缺省项都用默认值，改完重启生效（设置菜单里能点的项改完即时生效）。
路径：macOS `~/Library/Application Support/ds-pet/config.json`，Windows `%APPDATA%\ds-pet\config.json`，
Linux `$XDG_CONFIG_HOME/ds-pet/config.json`。写坏的文件会被改名为 `config.json.broken` 并按默认值启动。

| 键 | 默认 | 说明 |
|---|---|---|
| `opacity` | `1.0` | 不透明度，0.1–1.0 |
| `playback_speed` | `1.0` | 播放速率，1.0–2.0 |
| `lock_position` | `false` | 锁定位置，不受理拖拽 |
| `shift_drag_only` | `false` | 只有按住 Shift 才能拖动 |
| `power_saving_idle_secs` | `0` | 闲置多少秒后停帧，0 为关闭 |
| `throw_strength` | `1.0` | 松手甩出的力度倍率 |
| `pet_positions` | `[]` | 每只宠物的位置存档，程序自己写 |
| `pet_settings` | `[]` | 每只宠物各自的上面六项，顺序与 `pet_positions` 一致，程序自己写；在宠物身上右键改设置只影响那一只，托盘菜单里改的是所有宠物与新增宠物的默认值 |
| `custom_menu_items` | `[]` | 自定义命令，每项 `{"label": "名字", "command": "命令行"}`，列在菜单的「设置」与「退出」之间；命令经系统 shell 执行（`/bin/sh -c`，Windows 为 `cmd /C`），以当前用户身份运行，最多 20 项 |
| `agent_link` | 空 | Agent 联动：`{"custom_agents": [{"key": "gemini", "name": "Gemini CLI", "path": "~/.gemini/pet-events.jsonl"}], "enabled": ["gemini"]}`，最多 8 个；桌宠只读监听每个 JSON Lines 事件文件，Agent 开始干活、需要确认、出错、干完时宠物说一句，默认全部关闭，声明后在菜单的「Agent 联动」里打开。每行写成 `{"state": "working"}`（六种状态：`thinking`、`working`、`attention`、`error`、`idle`、`sleeping`），或 `{"event": "PreToolUse", "tool": "bash"}`（事件名与 Claude Code hooks 同名） |
| `todos` | `[]` | 待办，每项 `{"text": "要做的事", "at": "2026-05-01 09:00"}`；`at` 也接受 `09:00`（今天，已过则明天）与 `+90m` / `+2h` / `+3d` |
| `todo_reminders` | `true` | 到点用气泡提醒并朗读，提醒过的待办从列表里移除 |
| `festival_reminders` | `true` | 每天早上九点遇到节日说一句祝福 |
| `custom_festivals` | `[]` | 自定义节日，每项一个字符串，如 `"5/20 网络情人节"` |
| `hourly_chime` | `false` | 整点报时 |
| `show_weather` | `true` | 每天早上八点播报天气 |
| `weather_lat` / `weather_lon` / `weather_city` | 按 IP 定位 | 写死天气播报用的位置与城市名 |
| `check_updates` | `true` | 启动后与之后每六小时检查新版本 |
| `deepseek_api_key` | 空 | 余额查询用的 API Key；启动时搬进系统钥匙串并从文件里清除，之后只存钥匙串 |
| `balance_refresh_minutes` | `30` | 自动查余额的间隔分钟数，0 为不自动查 |
| `ai_base_url` | `https://api.deepseek.com` | 对话用的 OpenAI 兼容接口地址 |
| `ai_model` | `deepseek-chat` | 对话模型 |
| `ai_system_prompt` | 内置提示词 | 对话的系统提示词 |
| `ai_api_key` | 空 | 对话用的 API Key，存法同 `deepseek_api_key` |
| `explain_dropped_files` | `false` | 吃掉文本文件时让 AI 讲讲文件内容 |
| `vision_model` | 同 `ai_model` | 看屏幕、识别与翻译屏幕文字用的模型，需要能看图 |
| `screen_watch_minutes` | `0` | 每隔多少分钟主动看一眼屏幕并说一句，0 为不主动看 |


| 平台 | 状态 |
|---|---|
| macOS 11+ | 主线，功能完整 |
| Windows | 可编译；点击穿透未实现 |
| Linux / X11 | 可编译；右键菜单与点击穿透未实现 |
| Linux / Wayland | 部分合成器不支持透明窗口 |

## 许可

本项目代码许可待定。资产来自上游 MIT 项目，依赖许可见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

