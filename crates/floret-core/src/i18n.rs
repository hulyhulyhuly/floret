//! Locale model and Floret's UI string catalog.
//!
//! Tags are BCP-47 and match the locale keys of `gpui-component`'s bundled
//! `rust-i18n` catalog, so a [`Locale`] can be passed straight to
//! `gpui_kit::component::set_locale(locale.tag())`.
//!
//! Floret's own strings live in a compile-time table (see [`TextKey`]): every
//! key must name a translation for every locale or the crate does not build,
//! so a missing translation can never reach users as a raw key.

use std::fmt::{self, Write as _};

use serde::{Deserialize, Serialize};

use crate::model::{NoteColor, ViewMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Locale {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "zh-TW")]
    TraditionalChinese,
    #[serde(rename = "zh-CN")]
    SimplifiedChinese,
}

impl Locale {
    pub const ALL: [Self; 3] = [
        Self::English,
        Self::TraditionalChinese,
        Self::SimplifiedChinese,
    ];

    /// BCP-47 tag.
    pub const fn tag(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::TraditionalChinese => "zh-TW",
            Self::SimplifiedChinese => "zh-CN",
        }
    }

    /// Name of the locale in its own language, for the language picker.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::TraditionalChinese => "繁體中文",
            Self::SimplifiedChinese => "简体中文",
        }
    }

    /// Best-effort match of an OS or user supplied tag such as `en-US`,
    /// `zh_TW.UTF-8` or `zh-Hant-HK`. A Chinese script subtag outranks the
    /// region. Returns `None` for unsupported languages.
    pub fn from_tag(tag: &str) -> Option<Self> {
        let normalized = tag
            .split('.')
            .next()
            .unwrap_or_default()
            .replace('_', "-")
            .to_ascii_lowercase();
        let mut parts = normalized.split('-');
        match parts.next()? {
            "en" => Some(Self::English),
            "zh" => {
                // `zh-Hans-HK` reads Simplified, so the region only counts
                // when no script is named.
                let script = parts.clone().find(|p| matches!(*p, "hans" | "hant"));
                let traditional = match script {
                    Some(script) => script == "hant",
                    None => parts.any(|p| matches!(p, "tw" | "hk" | "mo")),
                };
                Some(if traditional {
                    Self::TraditionalChinese
                } else {
                    Self::SimplifiedChinese
                })
            }
            _ => None,
        }
    }

    /// Like [`Locale::from_tag`], falling back to the default locale.
    pub fn resolve(tag: &str) -> Self {
        Self::from_tag(tag).unwrap_or_default()
    }

    /// The UI string for `key` in this locale.
    pub const fn tr(self, key: TextKey) -> &'static str {
        translate(self, key)
    }

    /// Like [`Locale::tr`], substituting `{name}` placeholders from `args`.
    /// Placeholders without a matching argument are kept verbatim so a
    /// mistake shows up in the UI instead of silently dropping text.
    pub fn tr_fmt(self, key: TextKey, args: &[(&str, &dyn fmt::Display)]) -> String {
        let template = self.tr(key);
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

    /// The first character of `text` that only exists in the *other*
    /// Chinese script, checked against a list of common telltale characters.
    /// Catalog tests use it to catch copy-paste slips such as a Simplified
    /// string in the Traditional column. Always `None` for English.
    pub fn foreign_script_char(self, text: &str) -> Option<char> {
        let foreign = match self {
            Self::English => return None,
            Self::TraditionalChinese => SIMPLIFIED_ONLY,
            Self::SimplifiedChinese => TRADITIONAL_ONLY,
        };
        text.chars().find(|c| foreign.contains(*c))
    }
}

// Characters that exist in only one script, pairwise aligned.
const SIMPLIFIED_ONLY: &str =
    "们设个为这么删笔记开关图认数据录档导键显动时无选项览编辑样体颜启储复类从栏侧边击贴钉页层盘标";
const TRADITIONAL_ONLY: &str =
    "們設個為這麼刪筆記開關圖認數據錄檔導鍵顯動時無選項覽編輯樣體顏啟儲複類從欄側邊擊貼釘頁層盤標";

/// Declares [`TextKey`], [`TextKey::ALL`] and the translation function from
/// one table, so each key's translations sit side by side and the macro's
/// grammar rejects a row that is missing a locale.
macro_rules! text_catalog {
    ($($(#[doc = $doc:literal])* $key:ident => $en:expr, $zh_tw:expr, $zh_cn:expr;)+) => {
        /// Identifier of a localized UI string; see [`Locale::tr`].
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum TextKey {
            $($(#[doc = $doc])* $key,)+
        }

        impl TextKey {
            /// Every key, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$key,)+];
        }

        const fn translate(locale: Locale, key: TextKey) -> &'static str {
            match key {
                $(TextKey::$key => match locale {
                    Locale::English => $en,
                    Locale::TraditionalChinese => $zh_tw,
                    Locale::SimplifiedChinese => $zh_cn,
                },)+
            }
        }
    };
}

// key => English, Traditional Chinese (zh-TW), Simplified Chinese (zh-CN);
text_catalog! {
    // --- Application ---
    AppName => "Floret", "Floret", "Floret";
    AppTagline => "Markdown sticky notes for your desktop", "桌面上的 Markdown 便利貼", "桌面上的 Markdown 便签";

    // --- Notes ---
    NewNote => "New Note", "新增筆記", "新建笔记";
    QuickNote => "Quick Note", "快速筆記", "快速笔记";
    SearchPlaceholder => "Search notes…", "搜尋筆記…", "搜索笔记…";
    AllNotes => "All Notes", "所有筆記", "全部笔记";
    PinnedNotes => "Pinned", "已置頂", "已置顶";
    /// Fallback for [`crate::model::Note::display_title`].
    Untitled => "Untitled", "未命名", "无标题";
    NoNotes => "No notes yet", "還沒有筆記", "还没有笔记";
    NoSearchResults => "No matching notes", "找不到符合的筆記", "没有匹配的笔记";
    Pin => "Pin to Top", "置頂", "置顶";
    Unpin => "Unpin", "取消置頂", "取消置顶";
    PinAsTile => "Pin as Desktop Tile", "釘選為桌面磁貼", "固定为桌面磁贴";
    CloseTile => "Close Tile", "關閉磁貼", "关闭磁贴";
    AlwaysOnTop => "Always on Top", "保持在最上層", "窗口置顶";
    ColorLabel => "Color", "顏色", "颜色";
    MoveToCategory => "Move to Category", "移至分類", "移动到分类";
    ImportMarkdown => "Import Markdown…", "匯入 Markdown…", "导入 Markdown…";
    ExportMarkdown => "Export Markdown…", "匯出 Markdown…", "导出 Markdown…";
    CopyMarkdown => "Copy Markdown", "複製 Markdown", "复制 Markdown";
    CopiedToClipboard => "Copied to clipboard", "已複製到剪貼簿", "已复制到剪贴板";
    DeleteNote => "Delete Note", "刪除筆記", "删除笔记";
    DeleteNoteConfirm => "Delete this note?", "要刪除這則筆記嗎？", "要删除这条笔记吗？";
    WordCount => "Words", "字數", "字数";
    /// Placeholder: `{count}`.
    WordCountValue => "Words: {count}", "字數：{count}", "字数：{count}";
    Saved => "Saved", "已儲存", "已保存";
    Saving => "Saving…", "儲存中…", "保存中…";
    Unsaved => "Unsaved changes", "尚未儲存", "未保存";
    /// Placeholder: `{error}`.
    SaveFailed => "Couldn't save: {error}", "無法儲存：{error}", "无法保存：{error}";

    // --- Editor modes and formatting toolbar ---
    ModeEdit => "Edit", "編輯", "编辑";
    ModeSplit => "Split", "分割", "分栏";
    ModePreview => "Preview", "預覽", "预览";
    FormatBold => "Bold", "粗體", "粗体";
    FormatItalic => "Italic", "斜體", "斜体";
    FormatStrikethrough => "Strikethrough", "刪除線", "删除线";
    FormatInlineCode => "Inline Code", "行內程式碼", "行内代码";
    FormatHeading => "Heading", "標題", "标题";
    FormatBulletList => "Bulleted List", "項目符號清單", "无序列表";
    FormatOrderedList => "Numbered List", "編號清單", "有序列表";
    FormatTaskList => "Task List", "待辦清單", "任务列表";
    FormatBlockquote => "Quote", "引用", "引用";
    FormatCodeBlock => "Code Block", "程式碼區塊", "代码块";
    FormatLink => "Link", "連結", "链接";
    FormatTable => "Table", "表格", "表格";

    // --- Categories ---
    Categories => "Categories", "分類", "分类";
    Uncategorized => "Uncategorized", "未分類", "未分类";
    NewCategory => "New Category", "新增分類", "新建分类";
    RenameCategory => "Rename Category", "重新命名分類", "重命名分类";
    DeleteCategory => "Delete Category", "刪除分類", "删除分类";
    CategoryNamePlaceholder => "Category name", "分類名稱", "分类名称";
    /// Placeholder: `{name}`.
    DeleteCategoryConfirm =>
        "Delete “{name}”? Its notes will move to Uncategorized.",
        "要刪除「{name}」嗎？其中的筆記會移至「未分類」。",
        "要删除“{name}”吗？其中的笔记将移至“未分类”。";
    CategoryNameInvalid =>
        "Use 1–64 characters without “/”, “\\” or “..”.",
        "請使用 1–64 個字元，且不可包含「/」、「\\」或「..」。",
        "请使用 1–64 个字符，且不能包含“/”“\\”或“..”。";
    CategoryAlreadyExists => "A category with this name already exists.", "已有同名的分類。", "已存在同名分类。";

    // --- Settings ---
    Settings => "Settings", "設定", "设置";
    SettingsGeneral => "General", "一般", "常规";
    SettingsAppearance => "Appearance", "外觀", "外观";
    SettingsEditor => "Editor", "編輯器", "编辑器";
    SettingsTiles => "Desktop Tiles", "桌面磁貼", "桌面磁贴";
    SettingsShortcuts => "Shortcuts", "快捷鍵", "快捷键";
    SettingsStorage => "Storage", "儲存空間", "存储";
    SettingsAbout => "About", "關於", "关于";
    Theme => "Theme", "主題", "主题";
    ThemeSystem => "System", "跟隨系統", "跟随系统";
    ThemeLight => "Light", "淺色", "浅色";
    ThemeDark => "Dark", "深色", "深色";
    Language => "Language", "語言", "语言";
    LanguageSystem => "System Default", "跟隨系統", "跟随系统";
    FontSize => "Font Size", "字型大小", "字体大小";
    TabIndentSize => "Indent Width", "縮排寬度", "缩进宽度";
    DefaultViewMode => "Default View", "預設檢視模式", "默认视图";
    DefaultNoteColor => "Default Note Color", "預設筆記顏色", "默认笔记颜色";
    AutoSave => "Auto Save", "自動儲存", "自动保存";
    AutoSaveDelay => "Auto Save Delay (ms)", "自動儲存延遲（毫秒）", "自动保存延迟（毫秒）";
    CloseToTray => "Close to Tray", "關閉時縮小到系統匣", "关闭时最小化到托盘";
    LaunchAtLogin => "Launch at Login", "登入時自動啟動", "开机时自动启动";
    TileOpacity => "Tile Opacity", "磁貼不透明度", "磁贴不透明度";
    RenderRawHtml => "Render Raw HTML", "轉譯原始 HTML", "渲染原始 HTML";
    TileRenderMarkdown => "Render Markdown in Tiles", "在磁貼中轉譯 Markdown", "在磁贴中渲染 Markdown";
    TileDoubleClickToEdit => "Double-Click Tile to Edit", "按兩下磁貼以編輯", "双击磁贴进行编辑";
    ShortcutNewNote => "New note", "新增筆記", "新建笔记";
    ShortcutToggleNotes => "Show / hide notes", "顯示／隱藏筆記", "显示/隐藏笔记";
    ShortcutToggleMain => "Show / hide main window", "顯示／隱藏主視窗", "显示/隐藏主窗口";
    ShortcutDisabled => "Disabled", "已停用", "已禁用";
    ShortcutRecordHint => "Press a key combination…", "請按下快捷鍵組合…", "请按下快捷键组合…";
    DataDirectory => "Data Directory", "資料目錄", "数据目录";
    ChangeDataDirectory => "Change…", "變更…", "更改…";
    ResetToDefault => "Reset to Default", "還原為預設值", "恢复默认";
    OpenDataFolder => "Open Data Folder", "開啟資料目錄", "打开数据文件夹";
    MigrateDataConfirm => "Copy your notes to the new location?", "要將筆記複製到新位置嗎？", "要将笔记复制到新位置吗？";
    CleanUnusedImages => "Clean Unused Images", "清除未使用的圖片", "清理未使用的图片";
    /// Placeholder: `{count}`.
    CleanUnusedImagesDone => "Removed unused images: {count}", "已清除未使用的圖片：{count} 張", "已清理未使用的图片：{count} 张";

    // --- Tray menu ---
    TrayTooltip => "Floret", "Floret", "Floret";
    TrayOpenMainWindow => "Open Floret", "開啟 Floret", "打开 Floret";
    TrayNewNote => "New Note", "新增筆記", "新建笔记";
    TrayShowNotes => "Show Notes", "顯示筆記", "显示笔记";
    TrayHideNotes => "Hide Notes", "隱藏筆記", "隐藏笔记";
    TraySettings => "Settings…", "設定…", "设置…";
    TrayQuit => "Quit Floret", "結束 Floret", "退出 Floret";

    // --- About ---
    AboutDescription =>
        "Floret is a local-first Markdown sticky-note app. Your notes stay on your device as plain .md files.",
        "Floret 是一款本機優先的 Markdown 便利貼應用程式，你的筆記會以純 .md 檔案保存在自己的裝置上。",
        "Floret 是一款本地优先的 Markdown 便签应用，你的笔记以纯 .md 文件保存在自己的设备上。";
    /// Placeholder: `{version}`.
    AboutVersion => "Version {version}", "版本 {version}", "版本 {version}";
    AboutAttribution => "Inspired by Floral Notepaper.", "靈感來自 Floral Notepaper。", "灵感来自 Floral Notepaper。";
    AboutLicense => "Released under the MIT License.", "以 MIT 授權條款發布。", "基于 MIT 许可证发布。";
    AboutSourceCode => "Source Code", "原始碼", "源代码";

    // --- Note colors ---
    ColorYellow => "Yellow", "黃色", "黄色";
    ColorGreen => "Green", "綠色", "绿色";
    ColorBlue => "Blue", "藍色", "蓝色";
    ColorPink => "Pink", "粉紅色", "粉色";
    ColorPurple => "Purple", "紫色", "紫色";
    ColorGray => "Gray", "灰色", "灰色";
    ColorOrange => "Orange", "橙色", "橙色";
    ColorTeal => "Teal", "藍綠色", "蓝绿色";
    ColorIndigo => "Indigo", "靛藍色", "靛蓝色";
    ColorRed => "Red", "紅色", "红色";
    ColorBrown => "Brown", "棕色", "棕色";
    ColorWhite => "White", "白色", "白色";
    ColorCustom => "Custom", "自訂顏色", "自定义颜色";

    // --- Common actions ---
    Ok => "OK", "確定", "确定";
    Cancel => "Cancel", "取消", "取消";
    Create => "Create", "建立", "创建";
    Rename => "Rename", "重新命名", "重命名";
    Delete => "Delete", "刪除", "删除";
    Close => "Close", "關閉", "关闭";
    Browse => "Browse…", "瀏覽…", "浏览…";
    Error => "Error", "錯誤", "错误";

    // --- First-run welcome note ---
    /// Must equal the first heading of [`TextKey::WelcomeNoteBody`].
    WelcomeNoteTitle => "Welcome to Floret", "歡迎使用 Floret", "欢迎使用 Floret";
    WelcomeNoteBody => WELCOME_EN, WELCOME_ZH_TW, WELCOME_ZH_CN;
}

impl From<ViewMode> for TextKey {
    fn from(mode: ViewMode) -> Self {
        match mode {
            ViewMode::Edit => Self::ModeEdit,
            ViewMode::Split => Self::ModeSplit,
            ViewMode::Preview => Self::ModePreview,
        }
    }
}

impl From<NoteColor> for TextKey {
    fn from(color: NoteColor) -> Self {
        match color {
            NoteColor::Yellow => Self::ColorYellow,
            NoteColor::Green => Self::ColorGreen,
            NoteColor::Blue => Self::ColorBlue,
            NoteColor::Pink => Self::ColorPink,
            NoteColor::Purple => Self::ColorPurple,
            NoteColor::Gray => Self::ColorGray,
            NoteColor::Orange => Self::ColorOrange,
            NoteColor::Teal => Self::ColorTeal,
            NoteColor::Indigo => Self::ColorIndigo,
            NoteColor::Red => Self::ColorRed,
            NoteColor::Brown => Self::ColorBrown,
            NoteColor::White => Self::ColorWhite,
            NoteColor::Custom(_) => Self::ColorCustom,
        }
    }
}

const WELCOME_EN: &str = r#"# Welcome to Floret

Floret keeps your notes as plain **Markdown** files on your own computer — offline, private and easy to back up.

## Try it out

- [x] Open Floret
- [ ] Create a note with the **New Note** button or the global shortcut
- [ ] Pin a note to your desktop as a tile
- [ ] Click this checkbox in the preview to tick it off

## Markdown at a glance

| You type | You get |
| --- | --- |
| `**bold**` | **bold** |
| `*italic*` | *italic* |
| `~~strike~~` | ~~strike~~ |
| `` `code` `` | `code` |

```rust
fn main() {
    println!("Hello, Floret!");
}
```

> Notes are ordinary `.md` files in your data directory, so any editor can open them.

> [!TIP]
> Switch between **Edit**, **Split** and **Preview** from the toolbar, and organize notes with categories in the sidebar. Write a #tag in any note to find it by that tag later.
"#;

const WELCOME_ZH_TW: &str = r#"# 歡迎使用 Floret

Floret 會把你的筆記以純 **Markdown** 檔案保存在你自己的電腦上——離線、私密，也方便備份。

## 動手試試

- [x] 開啟 Floret
- [ ] 用「新增筆記」按鈕或全域快捷鍵建立一則筆記
- [ ] 把筆記釘選到桌面成為磁貼
- [ ] 在預覽中點擊這個核取方塊來完成它

## Markdown 速覽

| 輸入 | 效果 |
| --- | --- |
| `**粗體**` | **粗體** |
| `*斜體*` | *斜體* |
| `~~刪除線~~` | ~~刪除線~~ |
| `` `程式碼` `` | `程式碼` |

```rust
fn main() {
    println!("哈囉，Floret！");
}
```

> 筆記就是資料目錄中的一般 `.md` 檔案，任何編輯器都能開啟。

> [!TIP]
> 可以從工具列切換「編輯」、「分割」與「預覽」模式，並在側邊欄用分類整理筆記。在任何筆記中輸入 #標籤，之後就能依標籤找到它。
"#;

const WELCOME_ZH_CN: &str = r#"# 欢迎使用 Floret

Floret 会把你的笔记以纯 **Markdown** 文件保存在你自己的电脑上——离线、私密，也便于备份。

## 动手试试

- [x] 打开 Floret
- [ ] 用“新建笔记”按钮或全局快捷键创建一条笔记
- [ ] 把笔记固定到桌面成为磁贴
- [ ] 在预览中点击这个复选框来完成它

## Markdown 速览

| 输入 | 效果 |
| --- | --- |
| `**粗体**` | **粗体** |
| `*斜体*` | *斜体* |
| `~~删除线~~` | ~~删除线~~ |
| `` `代码` `` | `代码` |

```rust
fn main() {
    println!("你好，Floret！");
}
```

> 笔记就是数据目录中的普通 `.md` 文件，任何编辑器都能打开。

> [!TIP]
> 可以从工具栏切换“编辑”“分栏”和“预览”模式，并在侧边栏用分类整理笔记。在任何笔记中输入 #标签，之后就能按标签找到它。
"#;

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn tags_round_trip() {
        for locale in Locale::ALL {
            assert_eq!(Locale::from_tag(locale.tag()), Some(locale));
        }
    }

    #[test]
    fn matches_os_style_tags() {
        assert_eq!(Locale::from_tag("en_US.UTF-8"), Some(Locale::English));
        assert_eq!(
            Locale::from_tag("zh-Hant-HK"),
            Some(Locale::TraditionalChinese)
        );
        assert_eq!(Locale::from_tag("zh_TW"), Some(Locale::TraditionalChinese));
        assert_eq!(Locale::from_tag("zh"), Some(Locale::SimplifiedChinese));
        assert_eq!(Locale::from_tag("fr-FR"), None);
        assert_eq!(Locale::resolve(""), Locale::English);
    }

    #[test]
    fn chinese_script_outranks_region() {
        for tag in ["zh-Hans-HK", "zh-Hans-TW", "zh_Hans_MO", "zh-Hans"] {
            assert_eq!(
                Locale::from_tag(tag),
                Some(Locale::SimplifiedChinese),
                "{tag}"
            );
        }
        for tag in ["zh-Hant-CN", "zh-Hant-SG", "zh-Hant", "zh-HK", "zh-MO"] {
            assert_eq!(
                Locale::from_tag(tag),
                Some(Locale::TraditionalChinese),
                "{tag}"
            );
        }
        for tag in ["zh-CN", "zh-SG"] {
            assert_eq!(
                Locale::from_tag(tag),
                Some(Locale::SimplifiedChinese),
                "{tag}"
            );
        }
    }

    #[test]
    fn serde_uses_bcp47_tags() {
        let json = serde_json::to_string(&Locale::TraditionalChinese).expect("serialize");
        assert_eq!(json, "\"zh-TW\"");
    }

    #[test]
    fn every_key_has_a_non_blank_translation() {
        assert!(TextKey::ALL.len() > 100, "catalog unexpectedly small");
        for &key in TextKey::ALL {
            for locale in Locale::ALL {
                let text = locale.tr(key);
                assert!(!text.trim().is_empty(), "{key:?} is blank in {locale:?}");
                assert_eq!(
                    text,
                    text.trim_start(),
                    "{key:?} has leading space in {locale:?}"
                );
            }
        }
    }

    #[test]
    fn keys_are_unique() {
        let unique: BTreeSet<String> = TextKey::ALL.iter().map(|k| format!("{k:?}")).collect();
        assert_eq!(unique.len(), TextKey::ALL.len());
    }

    fn placeholders(template: &str) -> BTreeSet<&str> {
        let mut found = BTreeSet::new();
        let mut rest = template;
        while let Some(open) = rest.find('{') {
            let after = &rest[open + 1..];
            let Some(close) = after.find('}') else { break };
            let name = &after[..close];
            if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                found.insert(name);
            }
            rest = &after[close + 1..];
        }
        found
    }

    #[test]
    fn placeholders_agree_across_locales() {
        for &key in TextKey::ALL {
            // The welcome note is Markdown with Rust code (`fn main() {`), not
            // a template; it never goes through `tr_fmt`.
            if key == TextKey::WelcomeNoteBody {
                continue;
            }
            let expected = placeholders(Locale::English.tr(key));
            for locale in Locale::ALL {
                assert_eq!(
                    placeholders(locale.tr(key)),
                    expected,
                    "{key:?} placeholders differ in {locale:?}"
                );
            }
        }
    }

    #[test]
    fn tr_fmt_substitutes_named_arguments() {
        assert_eq!(
            Locale::English.tr_fmt(TextKey::WordCountValue, &[("count", &42)]),
            "Words: 42"
        );
        assert_eq!(
            Locale::TraditionalChinese.tr_fmt(TextKey::CleanUnusedImagesDone, &[("count", &3)]),
            "已清除未使用的圖片：3 張"
        );
        assert_eq!(
            Locale::SimplifiedChinese.tr_fmt(TextKey::DeleteCategoryConfirm, &[("name", &"工作")]),
            "要删除“工作”吗？其中的笔记将移至“未分类”。"
        );
    }

    #[test]
    fn tr_fmt_keeps_unknown_or_unclosed_placeholders() {
        assert_eq!(
            Locale::English.tr_fmt(TextKey::WordCountValue, &[("other", &1)]),
            "Words: {count}"
        );
        assert_eq!(Locale::English.tr_fmt(TextKey::Ok, &[]), "OK");
        // Text without placeholders passes through even with arguments.
        assert_eq!(
            Locale::English.tr_fmt(TextKey::AppName, &[("count", &1)]),
            "Floret"
        );
    }

    #[test]
    fn welcome_note_title_matches_body_heading() {
        for locale in Locale::ALL {
            let body = locale.tr(TextKey::WelcomeNoteBody);
            assert_eq!(
                crate::markdown::derive_title(body).as_deref(),
                Some(locale.tr(TextKey::WelcomeNoteTitle)),
                "{locale:?}"
            );
        }
    }

    #[test]
    fn welcome_note_showcases_markdown_features() {
        for locale in Locale::ALL {
            let body = locale.tr(TextKey::WelcomeNoteBody);
            assert!(body.contains("\n## "), "{locale:?}: subheading");
            assert!(body.contains("| --- | --- |"), "{locale:?}: table");
            assert!(
                body.contains("- [ ] ") && body.contains("- [x] "),
                "{locale:?}: tasks"
            );
            assert!(body.contains("```rust\n"), "{locale:?}: code block");
            assert!(body.contains("\n> "), "{locale:?}: blockquote");
            assert!(body.contains("> [!TIP]\n"), "{locale:?}: alert");
            // A real tag, so the sidebar has one to show from the start.
            assert_eq!(crate::search::extract_tags(body).len(), 1, "{locale:?}");
            // Every task in the welcome note must be toggleable.
            for index in 0..4 {
                assert!(
                    crate::markdown::toggle_task_checkbox(body, index).is_some(),
                    "{locale:?}: task {index}"
                );
            }
            assert!(crate::markdown::toggle_task_checkbox(body, 4).is_none());
        }
    }

    #[test]
    fn about_text_credits_floral_notepaper() {
        for locale in Locale::ALL {
            assert!(
                locale
                    .tr(TextKey::AboutAttribution)
                    .contains("Floral Notepaper")
            );
        }
    }

    #[test]
    fn chinese_scripts_are_not_mixed() {
        for &key in TextKey::ALL {
            for locale in Locale::ALL {
                if let Some(c) = locale.foreign_script_char(locale.tr(key)) {
                    panic!("{key:?}: {locale:?} contains {c:?} from the other script");
                }
            }
        }
    }

    #[test]
    fn script_lists_are_aligned_and_disjoint() {
        assert_eq!(
            SIMPLIFIED_ONLY.chars().count(),
            TRADITIONAL_ONLY.chars().count()
        );
        assert_eq!(
            Locale::TraditionalChinese.foreign_script_char("設定與编辑"),
            Some('编')
        );
        assert_eq!(
            Locale::SimplifiedChinese.foreign_script_char("设置與編輯"),
            Some('編')
        );
        assert_eq!(Locale::English.foreign_script_char("编輯"), None);
        assert!(
            SIMPLIFIED_ONLY
                .chars()
                .all(|c| !TRADITIONAL_ONLY.contains(c))
        );
    }

    #[test]
    fn enum_labels_map_to_keys() {
        assert_eq!(TextKey::from(ViewMode::Split), TextKey::ModeSplit);
        assert_eq!(Locale::English.tr(ViewMode::Preview.into()), "Preview");
        for color in NoteColor::PRESETS {
            assert!(!Locale::TraditionalChinese.tr(color.into()).is_empty());
        }
        assert_eq!(Locale::SimplifiedChinese.tr(NoteColor::Gray.into()), "灰色");
    }

    #[test]
    fn tr_is_usable_in_const_context() {
        const NAME: &str = Locale::English.tr(TextKey::AppName);
        assert_eq!(NAME, crate::APP_NAME);
    }
}
