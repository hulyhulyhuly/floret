//! UI strings for the app layer.
//!
//! Most strings come from `floret_core::i18n` ([`TextKey`]); this table holds
//! the few that only the GUI needs (relative times, toasts, alert titles).
//! Like the core catalog, every key must list every locale or the crate does
//! not build.
//!
//! [`tr`] and [`tr_app`] read the active locale from the [`crate::state::AppState`]
//! global, so views never thread a locale through their constructors.

use std::fmt::{self, Write as _};

use floret_core::i18n::{Locale, TextKey};
use gpui_kit::App;

macro_rules! app_text_catalog {
    ($($key:ident => $en:expr, $zh_tw:expr, $zh_cn:expr;)+) => {
        /// Identifier of an app-local UI string; see [`tr_app`].
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum AppText {
            $($key,)+
        }

        impl AppText {
            #[cfg(test)]
            pub const ALL: &'static [Self] = &[$(Self::$key,)+];

            pub const fn get(self, locale: Locale) -> &'static str {
                match self {
                    $(Self::$key => match locale {
                        Locale::English => $en,
                        Locale::TraditionalChinese => $zh_tw,
                        Locale::SimplifiedChinese => $zh_cn,
                    },)+
                }
            }
        }
    };
}

// key => English, Traditional Chinese (zh-TW), Simplified Chinese (zh-CN);
app_text_catalog! {
    Save => "Save", "儲存", "保存";
    TileBadge => "Tile", "磁貼", "磁贴";
    InsertImage => "Insert Image…", "插入圖片…", "插入图片…";
    PasteImage => "Paste Image", "貼上圖片", "粘贴图片";
    NoImageOnClipboard => "The clipboard holds no image.", "剪貼簿中沒有圖片。", "剪贴板中没有图片。";
    SelectOrCreateNote => "Select a note, or create a new one.", "選擇一則筆記，或建立新筆記。", "选择一条笔记，或新建笔记。";
    TitlePlaceholderHint => "Title (optional)", "標題（選填）", "标题（可选）";
    EditorPlaceholder => "Start writing in Markdown…", "開始用 Markdown 書寫…", "开始用 Markdown 书写…";

    // Relative times. Placeholders: `{count}`.
    JustNow => "Just now", "剛剛", "刚刚";
    MinutesAgo => "{count} min ago", "{count} 分鐘前", "{count} 分钟前";
    HoursAgo => "{count} h ago", "{count} 小時前", "{count} 小时前";
    Yesterday => "Yesterday", "昨天", "昨天";

    // Toasts. Placeholders as named.
    ImportedNote => "Imported “{title}”", "已匯入「{title}」", "已导入“{title}”";
    ImportFailed => "Couldn't import: {error}", "無法匯入：{error}", "无法导入：{error}";
    ExportedNote => "Exported to {path}", "已匯出至 {path}", "已导出到 {path}";
    ExportFailed => "Couldn't export: {error}", "無法匯出：{error}", "无法导出：{error}";
    NoteMovedToTrash => "Note moved to the trash", "筆記已移至垃圾桶", "笔记已移至回收站";
    DeleteFailed => "Couldn't delete: {error}", "無法刪除：{error}", "无法删除：{error}";
    ImageSaveFailed => "Couldn't save the image: {error}", "無法儲存圖片：{error}", "无法保存图片：{error}";
    ActionFailed => "Something went wrong: {error}", "發生錯誤：{error}", "出现错误：{error}";
    SettingsSaveFailed => "Couldn't save settings: {error}", "無法儲存設定：{error}", "无法保存设置：{error}";
    HotkeyUnavailable => "Shortcut {shortcut} is unavailable: {error}", "快捷鍵 {shortcut} 無法使用：{error}", "快捷键 {shortcut} 不可用：{error}";

    // File dialog filters.
    MarkdownFiles => "Markdown", "Markdown", "Markdown";
    TextFiles => "Text", "純文字", "纯文本";
    ImageFiles => "Images", "圖片", "图片";

    // GitHub alert titles (`> [!NOTE]` …).
    AlertNote => "Note", "備註", "备注";
    AlertTip => "Tip", "提示", "提示";
    AlertImportant => "Important", "重要", "重要";
    AlertWarning => "Warning", "警告", "警告";
    AlertCaution => "Caution", "注意", "注意";
}

/// The locale the UI currently shows. Falls back to English before the app
/// state exists (e.g. in unit tests).
pub fn active_locale(cx: &App) -> Locale {
    crate::state::FloretAppGlobal::try_state(cx)
        .map(|state| state.read(cx).locale())
        .unwrap_or_default()
}

/// A core UI string in the active locale.
pub fn tr(cx: &App, key: TextKey) -> &'static str {
    active_locale(cx).tr(key)
}

/// An app-local UI string in the active locale.
pub fn tr_app(cx: &App, key: AppText) -> &'static str {
    key.get(active_locale(cx))
}

/// [`tr_app`] with `{name}` placeholders substituted from `args`. Unknown
/// placeholders stay verbatim, matching `Locale::tr_fmt`.
pub fn tr_app_fmt(cx: &App, key: AppText, args: &[(&str, &dyn fmt::Display)]) -> String {
    format_template(key.get(active_locale(cx)), args)
}

/// [`tr`] with placeholders, see `Locale::tr_fmt`.
pub fn tr_fmt(cx: &App, key: TextKey, args: &[(&str, &dyn fmt::Display)]) -> String {
    active_locale(cx).tr_fmt(key, args)
}

pub(crate) fn format_template(template: &str, args: &[(&str, &dyn fmt::Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let value = after_open.find('}').and_then(|close| {
            let name = &after_open[..close];
            args.iter()
                .find(|(arg, _)| *arg == name)
                .map(|(_, value)| (close, value))
        });
        match value {
            Some((close, value)) => {
                // Writing into a String cannot fail.
                let _ = write!(out, "{value}");
                rest = &after_open[close + 1..];
            }
            None => {
                out.push('{');
                rest = after_open;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_is_translated_and_non_empty() {
        for key in AppText::ALL {
            for locale in Locale::ALL {
                assert!(!key.get(locale).trim().is_empty(), "{key:?} / {locale:?}");
            }
        }
    }

    #[test]
    fn placeholders_match_across_locales() {
        fn placeholders(text: &str) -> Vec<&str> {
            let mut names: Vec<&str> = text
                .split('{')
                .skip(1)
                .filter_map(|part| part.split_once('}').map(|(name, _)| name))
                .collect();
            names.sort_unstable();
            names
        }
        for key in AppText::ALL {
            let english = placeholders(key.get(Locale::English));
            for locale in Locale::ALL {
                assert_eq!(
                    placeholders(key.get(locale)),
                    english,
                    "{key:?} / {locale:?}"
                );
            }
        }
    }

    #[test]
    fn format_template_substitutes_known_placeholders_only() {
        assert_eq!(
            format_template("{count} min ago", &[("count", &5)]),
            "5 min ago"
        );
        assert_eq!(
            format_template("{missing} {count}", &[("count", &1)]),
            "{missing} 1"
        );
        assert_eq!(format_template("no braces", &[]), "no braces");
    }
}
