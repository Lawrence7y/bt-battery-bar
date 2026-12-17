//! 界面语言：按 Windows 当前用户 UI 语言在简体中文 / 英文之间自动选择。
//!
//! 启动时（`init`）读取一次 `GetUserDefaultUILanguage`（kernel32，手写链接，
//! 不新增依赖）：LANGID 的主语言是中文（0x04，覆盖大陆/台湾/香港/新加坡/澳门等
//! 全部中文地区）就显示简体中文，其余一律英文。
//!
//! 对外只有两个文案入口：
//! - [`tr`]：`tr("中文", "English") -> &'static str`
//! - [`tw!`]：`tw!("中文", "English") -> windows::core::PCWSTR`，两个分支都是
//!   编译期 `w!` 静态宽字符串，返回的指针不会悬垂
//!
//! 单元测试用 [`with_lang`] 在当前线程强制语言（线程局部，不污染并行测试），
//! 不必也不能依赖运行测试的电脑本身是中文还是英文系统。

use std::sync::OnceLock;

/// 中文的主语言 ID（`LANGID & 0x03FF` 取主语言），含全部中文子语言/地区。
const LANG_CHINESE: u16 = 0x04;

/// 系统语言判定缓存：`init()` 在启动时填充，`is_zh()` 也会惰性填充。
static SYSTEM_ZH: OnceLock<bool> = OnceLock::new();

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    /// 当前用户 UI 语言的 LANGID（kernel32）。
    fn GetUserDefaultUILanguage() -> u16;
}

/// LANGID 的主语言是中文即用简体中文（所有中文地区统一简体），其余用英文。
pub fn zh_for_langid(langid: u16) -> bool {
    (langid & 0x03FF) == LANG_CHINESE
}

/// 查询系统当前用户 UI 语言并判定中/英（不读线程内强制值）。
fn detect_system_zh() -> bool {
    #[cfg(windows)]
    {
        // SAFETY: GetUserDefaultUILanguage 无参数、无失败路径。
        zh_for_langid(unsafe { GetUserDefaultUILanguage() })
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 启动时调用：缓存系统 UI 语言判定，之后整个进程沿用启动时的选择。
pub fn init() {
    let _ = SYSTEM_ZH.get_or_init(detect_system_zh);
}

/// 当前是否显示中文文案。
pub fn is_zh() -> bool {
    #[cfg(test)]
    {
        if let Some(forced) = FORCED_ZH.with(|c| c.get()) {
            return forced;
        }
    }
    *SYSTEM_ZH.get_or_init(detect_system_zh)
}

/// 按当前语言二选一文案。两个参数都是 `'static` 字面量，返回原样文本。
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if is_zh() { zh } else { en }
}

/// 按当前语言二选一宽字符串字面量，返回 `windows::core::PCWSTR`。
///
/// 两个分支都是 `w!` 的编译期静态字面量（不是栈上临时缓冲区），
/// 返回值可在任意 Windows API 调用中使用。
#[macro_export]
macro_rules! tw {
    ($zh:literal, $en:literal) => {{
        const ZH: ::windows::core::PCWSTR = ::windows::core::w!($zh);
        const EN: ::windows::core::PCWSTR = ::windows::core::w!($en);
        if $crate::i18n::is_zh() { ZH } else { EN }
    }};
}

#[cfg(test)]
thread_local! {
    /// 当前线程的强制语言（测试用）：`None` = 跟随系统判定。
    static FORCED_ZH: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// 测试专用：在当前线程强制指定语言执行 `f`，结束后恢复原值（支持嵌套）。
/// 只影响本线程，不干扰并行运行的其他测试。
#[cfg(test)]
pub fn with_lang<T>(zh: bool, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<bool>);
    impl Drop for Restore {
        fn drop(&mut self) {
            FORCED_ZH.with(|c| c.set(self.0));
        }
    }
    let prev = FORCED_ZH.with(|c| c.replace(Some(zh)));
    let _restore = Restore(prev);
    f()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::PCWSTR;

    /// 在函数内展开 `tw!` 并返回 PCWSTR：验证返回的指针指向静态字面量，
    /// 函数返回（栈帧销毁）后依然可读，不会悬垂。
    fn tw_sample() -> PCWSTR {
        crate::tw!("中文🎧", "English🎧")
    }

    #[test]
    fn tr_picks_branch_for_current_language() {
        assert_eq!(with_lang(true, || tr("中文", "English")), "中文");
        assert_eq!(with_lang(false, || tr("中文", "English")), "English");
    }

    #[test]
    fn tw_returns_static_wide_literal_for_each_language() {
        let zh = with_lang(true, tw_sample);
        let en = with_lang(false, tw_sample);
        assert!(!zh.is_null());
        assert!(!en.is_null());
        assert_ne!(zh.as_ptr(), en.as_ptr());
        unsafe {
            // 函数已返回：仍能完整读出，说明不是局部临时缓冲区。
            assert_eq!(zh.to_string().unwrap(), "中文🎧");
            assert_eq!(en.to_string().unwrap(), "English🎧");
            // UTF-16 码元数：BMP 中文字各 1 个，🎧(U+1F3A7) 是代理对 2 个。
            assert_eq!("中文🎧".encode_utf16().count(), 4);
            assert_eq!(zh.as_wide().len(), 4);
            assert_eq!("English🎧".encode_utf16().count(), 9);
            assert_eq!(en.as_wide().len(), 9);
            // 编译期字面量以 NUL 结尾。
            assert_eq!(*zh.as_ptr().add(4), 0);
            assert_eq!(*en.as_ptr().add(9), 0);
        }
    }

    #[test]
    fn all_chinese_regions_map_to_simplified_chinese() {
        // zh（中性）/ zh-CN / zh-TW / zh-HK / zh-SG / zh-MO
        for id in [0x0004u16, 0x0404, 0x0804, 0x0C04, 0x1004, 0x1404] {
            assert!(zh_for_langid(id), "LANGID 0x{id:04X} 应使用简体中文");
        }
        // en-US / en-GB / ja-JP / ko-KR / de-DE / fr-FR / ru-RU / 未指定
        for id in [
            0x0000u16, 0x0409, 0x0809, 0x0411, 0x0412, 0x0407, 0x040C, 0x0419,
        ] {
            assert!(!zh_for_langid(id), "LANGID 0x{id:04X} 应使用英文");
        }
    }

    #[test]
    fn default_language_follows_system_ui_language() {
        let expected = detect_system_zh();
        init();
        assert_eq!(is_zh(), expected);
        #[cfg(windows)]
        {
            let api = unsafe { GetUserDefaultUILanguage() };
            assert_eq!(expected, zh_for_langid(api));
        }
    }

    #[test]
    fn with_lang_restores_nested_state_and_stays_on_current_thread() {
        let system = {
            init();
            is_zh()
        };
        let opposite = !system;
        with_lang(opposite, || {
            assert_eq!(is_zh(), opposite);
            with_lang(system, || assert_eq!(is_zh(), system));
            assert_eq!(is_zh(), opposite);
            // 子线程不继承强制值，仍按系统判定。
            let child = std::thread::scope(|s| s.spawn(is_zh).join().unwrap());
            assert_eq!(child, system);
        });
        assert_eq!(is_zh(), system);
    }
}
