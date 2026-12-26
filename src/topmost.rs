//! 置顶看门狗：定期检查宠物窗口是否还在置顶层，掉了就重新设回去。
//! 全屏应用、远程桌面和一些窗口管理器会把别的窗口抬到桌宠上面，或者直接改掉桌宠的层级；这里只负责发现并恢复，不追究是谁改的。
//! 平台不支持读取层级时不做任何事。

use std::time::{Duration, Instant};

/// 两次检查之间的间隔
pub const CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// 距上次检查满了间隔才需要检查；从未检查过（`None`）视为需要
pub fn due(last_check: Option<Instant>, now: Instant) -> bool {
    last_check.is_none_or(|last| now.duration_since(last) >= CHECK_INTERVAL)
}

/// 读到的层级是「不在置顶层」才需要恢复；读不到层级（平台不支持）时不动窗口
pub fn needs_restore(is_topmost: Option<bool>) -> bool {
    is_topmost == Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAST: Duration = Duration::from_secs(60);

    #[test]
    fn never_checked_is_due() {
        assert!(due(None, Instant::now()));
    }

    fn ago(now: Instant, d: Duration) -> Instant {
        now.checked_sub(d).expect("测试用的时刻早于当前时间")
    }

    #[test]
    fn due_again_once_interval_has_passed() {
        let now = Instant::now();
        assert!(!due(Some(now), now));
        assert!(!due(Some(ago(now, CHECK_INTERVAL / 2)), now));
        assert!(due(Some(ago(now, CHECK_INTERVAL)), now));
        assert!(due(Some(ago(now, PAST)), now));
    }

    #[test]
    fn restores_only_when_reading_says_not_topmost() {
        assert!(needs_restore(Some(false)));
        assert!(!needs_restore(Some(true)));
        assert!(!needs_restore(None));
    }
}
