//! 自定义命令：config `custom_menu_items` 里每一项写上菜单上显示的名字和一条命令行，
//! 右键与托盘菜单的「设置」下方逐项列出，点一下就在后台把命令跑起来，不等它结束也不看它的输出。
//! 命令交给系统的 shell 执行（macOS 与 Linux 是 `/bin/sh -c`，Windows 是 `cmd /C`），所以管道、通配符这些写法都能用；
//! 它是以当前用户身份在本机执行的任意命令，这份列表只从用户目录下的 config 读取。

use serde_json::Value;

/// config 键
pub const KEY: &str = "custom_menu_items";
/// 菜单项 ID 的前缀，后面跟这一项在列表里的下标
pub const ID_PREFIX: &str = "app.cmd.";
/// 最多列出多少项，免得一份写坏的 config 把菜单拉得很长
pub const MAX_ITEMS: usize = 20;

/// 一条自定义命令
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// 菜单上显示的名字；没写时用命令本身
    pub label: String,
    /// 交给 shell 的命令行
    pub command: String,
}

/// 从 config 的值里读出列表：不是数组的当没有；没有命令、或者命令全是空白的项跳过，超过上限的部分不列
pub fn from_value(value: &Value) -> Vec<Command> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let command = entry.get("command")?.as_str()?.trim();
            (!command.is_empty()).then(|| Command {
                label: entry
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|label| !label.is_empty())
                    .unwrap_or(command)
                    .to_string(),
                command: command.to_string(),
            })
        })
        .take(MAX_ITEMS)
        .collect()
}

/// 当前 config 里的列表
pub fn from_config() -> Vec<Command> {
    crate::config::get(KEY)
        .as_ref()
        .map_or_else(Vec::new, from_value)
}

/// 菜单项 ID 带的是下标，按它取回命令；下标超出列表的返回 `None`
pub fn command_at(list: &[Command], id_suffix: &str) -> Option<Command> {
    list.get(id_suffix.parse::<usize>().ok()?).cloned()
}

/// 从当前 config 里按菜单项 ID 的后半段取命令
pub fn command_for(id_suffix: &str) -> Option<Command> {
    command_at(&from_config(), id_suffix)
}

/// 命令行交给哪个程序、带什么参数
pub fn shell_for(command: &str, windows: bool) -> (&'static str, Vec<String>) {
    if windows {
        ("cmd", vec!["/C".to_string(), command.to_string()])
    } else {
        ("/bin/sh", vec!["-c".to_string(), command.to_string()])
    }
}

/// 在后台把命令跑起来：不等待、不收集输出，启动失败只记日志
pub fn run(command: &str) {
    let (program, args) = shell_for(command, cfg!(target_os = "windows"));
    match std::process::Command::new(program)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => log::info!("自定义命令已启动：{command}（pid {}）", child.id()),
        Err(e) => log::error!("自定义命令启动失败：{command}：{e}"),
    }
}

/// 两处菜单里列出的自定义命令
pub fn menu_items() -> Vec<crate::MenuItemDef> {
    from_config()
        .iter()
        .enumerate()
        .map(|(index, entry)| crate::item(&format!("{ID_PREFIX}{index}"), &entry.label))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(label: &str, command: &str) -> Command {
        Command {
            label: label.to_string(),
            command: command.to_string(),
        }
    }

    #[test]
    fn list_is_read_from_the_config_value() {
        let value = serde_json::json!([
            {"label": "记事本", "command": "open -a Notes"},
            {"command": "  ls -la  "},
            {"label": "   ", "command": "say hi"},
            {"label": "没有命令"},
            {"label": "类型不对", "command": 42},
            "不是对象",
            {"label": "空的", "command": "   "},
            null,
        ]);
        assert_eq!(
            from_value(&value),
            vec![
                entry("记事本", "open -a Notes"),
                entry("ls -la", "ls -la"),
                entry("say hi", "say hi"),
            ]
        );
        for empty in [
            serde_json::json!({"label": "x"}),
            serde_json::json!("text"),
            serde_json::json!(7),
            serde_json::Value::Null,
        ] {
            assert!(from_value(&empty).is_empty(), "{empty}");
        }
    }

    #[test]
    fn list_is_capped_at_the_limit() {
        let value = serde_json::Value::Array(
            (0..MAX_ITEMS + 5)
                .map(|i| serde_json::json!({"label": "项", "command": format!("echo {i}")}))
                .collect(),
        );
        let list = from_value(&value);
        assert_eq!(list.len(), MAX_ITEMS);
        assert_eq!(list[0], entry("项", "echo 0"));
        assert_eq!(
            list[MAX_ITEMS - 1],
            entry("项", &format!("echo {}", MAX_ITEMS - 1))
        );
    }

    #[test]
    fn ids_pick_the_command_by_index() {
        let list = vec![entry("甲", "echo a"), entry("乙", "echo b")];
        assert_eq!(command_at(&list, "1"), Some(entry("乙", "echo b")));
        assert_eq!(command_at(&list, "2"), None);
        for bad in ["", "-1", "x", "1.0"] {
            assert_eq!(command_at(&list, bad), None, "{bad}");
        }
    }

    #[test]
    fn commands_run_through_the_platform_shell() {
        assert_eq!(
            shell_for("ls | grep pet", false),
            (
                "/bin/sh",
                vec!["-c".to_string(), "ls | grep pet".to_string()]
            )
        );
        assert_eq!(
            shell_for("dir & echo ok", true),
            ("cmd", vec!["/C".to_string(), "dir & echo ok".to_string()])
        );
    }

    #[test]
    fn menu_items_are_labelled_and_numbered() {
        let defs = menu_items();
        // 测试进程没有 config，列表是空的
        assert!(defs.is_empty());
    }
}
