//! 密钥保管：联网功能要用的 API Key 存在系统钥匙串里（macOS 钥匙串、Windows 凭据管理器、Linux 的 Secret Service），不写进配置文件。
//! 录入办法是把 key 写进 config（余额用 `deepseek_api_key`，AI 对话用 `ai_api_key`）：启动时它被搬进钥匙串，随后从配置里删掉。
//! 钥匙串用不了的时候（比如 Linux 上没装桌面密钥环），配置里的 key 照旧能用，只是仍然以明文留在配置里。

use crate::config;

/// 钥匙串里登记 key 用的服务名
pub const SERVICE: &str = "ds-pet";
/// 余额查询用的 key：钥匙串里的条目名，和 config 里用来录入的键
pub const DEEPSEEK_ACCOUNT: &str = "deepseek-api-key";
pub const DEEPSEEK_CONFIG_KEY: &str = "deepseek_api_key";

/// 启动时发现配置里有明文 key 时怎么办
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Plan {
    /// 两边都没有，没设过 key
    Missing,
    /// 配置里没有，用钥匙串里的
    UseStored,
    /// 钥匙串里没有，把配置里的存进去
    Import,
    /// 两边都有，以配置里的为准：用户改了 key 又写回配置，就再搬一次
    Replace,
}

/// 根据配置里有没有明文 key、钥匙串里有没有存的 key，决定用哪个、要不要搬
pub fn plan(config_plain: Option<&str>, has_stored: bool) -> Plan {
    let plain = config_plain.is_some_and(|k| !k.trim().is_empty());
    match (plain, has_stored) {
        (false, false) => Plan::Missing,
        (false, true) => Plan::UseStored,
        (true, false) => Plan::Import,
        (true, true) => Plan::Replace,
    }
}

/// 钥匙串里的条目；拿不到钥匙串服务时报错
fn entry(account: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, account).map_err(|e| e.to_string())
}

/// 读钥匙串里的 key：没存过是 `Ok(None)`，钥匙串用不了是 `Err`
pub fn stored_key(account: &str) -> Result<Option<String>, String> {
    match entry(account)?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// 把 key 写进钥匙串
pub fn store_key(account: &str, key: &str) -> Result<(), String> {
    let entry = entry(account)?;
    entry
        .set_password(key)
        .or_else(|_| {
            entry
                .delete_credential()
                .and_then(|()| entry.set_password(key))
        })
        .map_err(|e| e.to_string())
}

/// 启动时定下这次运行用的 key。要把配置里的搬进钥匙串时顺手搬了，搬成功就把配置里那条清掉；
/// 钥匙串用不了时退回用配置里的明文 key，没有就当没设过
pub fn key_for_this_run(
    account: &str,
    config_key: &str,
    config_plain: Option<String>,
) -> Option<String> {
    let plain = config_plain.filter(|k| !k.trim().is_empty());
    let stored = stored_key(account);
    let has_stored = matches!(stored, Ok(Some(_)));
    match plan(plain.as_deref(), has_stored) {
        Plan::Missing => None,
        Plan::UseStored => stored.ok().flatten(),
        Plan::Import | Plan::Replace => {
            let key = plain.unwrap_or_default();
            match store_key(account, &key) {
                Ok(()) => {
                    config::set(config_key, "");
                    Some(key)
                }
                Err(e) => {
                    log::warn!("钥匙串写入失败，key 仍以明文留在配置里：{e}");
                    Some(key)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_covers_every_combination() {
        assert_eq!(plan(None, false), Plan::Missing);
        assert_eq!(plan(Some(""), false), Plan::Missing);
        assert_eq!(plan(Some("  \n"), false), Plan::Missing);
        assert_eq!(plan(None, true), Plan::UseStored);
        assert_eq!(plan(Some("sk-1"), false), Plan::Import);
        assert_eq!(plan(Some(" sk-1 "), true), Plan::Replace);
        assert_eq!(plan(Some("sk-2"), true), Plan::Replace);
    }
}
