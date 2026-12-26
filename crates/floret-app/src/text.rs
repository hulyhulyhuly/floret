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

    // The entry in the "Move to Category" menus.
    NewCategoryMenu => "New Category…", "新增分類…", "新建分类…";

    // Sidebar tags. Placeholders: `{tag}`.
    Tags => "Tags", "標籤", "标签";
    TagsHint => "Write #tag in a note to list it here.", "在筆記中輸入 #標籤，就會列在這裡。", "在笔记中输入 #标签，就会列在这里。";
    FilterByTag => "Filter by #{tag}", "依 #{tag} 篩選", "按 #{tag} 筛选";
    ClearTagFilter => "Remove #{tag} filter", "移除 #{tag} 篩選", "移除 #{tag} 筛选";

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
    UnsavedTextKept => "Couldn't save “{title}” yet. Its text is kept, and Floret keeps trying.", "暫時無法儲存「{title}」。文字已保留，Floret 會持續重試。", "暂时无法保存“{title}”。文字已保留，Floret 会持续重试。";
    VersionRestored => "Restored the version from {time}", "已還原 {time} 的版本", "已恢复 {time} 的版本";
    ActionFailed => "Something went wrong: {error}", "發生錯誤：{error}", "出现错误：{error}";
    SettingsSaveFailed => "Couldn't save settings: {error}", "無法儲存設定：{error}", "无法保存设置：{error}";
    HotkeyUnavailable => "Shortcut {shortcut} is unavailable: {error}", "快捷鍵 {shortcut} 無法使用：{error}", "快捷键 {shortcut} 不可用：{error}";
    LaunchAtLoginFailed => "Couldn't change Launch at Login: {error}", "無法變更登入時自動啟動：{error}", "无法更改开机自动启动：{error}";
    MigrateDataDone => "Notes now live in {path}", "筆記已移至 {path}", "笔记已移至 {path}";
    MigrateDataFailed => "Couldn't move the data folder: {error}", "無法移動資料目錄：{error}", "无法移动数据文件夹：{error}";
    MigratingData => "Moving notes to {path}… Changes are saved when the move is done.", "正在將筆記移至 {path}…完成後才會儲存變更。", "正在将笔记移至 {path}…完成后才会保存更改。";
    OpenDataFolderFailed => "Couldn't open the data folder: {error}", "無法開啟資料目錄：{error}", "无法打开数据文件夹：{error}";
    ConfigRecovered => "Settings were damaged and have been reset. The old file was kept as {path}", "設定檔已損毀並重設為預設值。舊檔案保留為 {path}", "设置文件已损坏并已重置为默认值。旧文件保留为 {path}";
    ConfigPartlyIgnored => "Some settings were invalid and use their defaults: {fields}. The original file was kept as {path}", "部分設定無效，已改用預設值：{fields}。原始檔案保留為 {path}", "部分设置无效，已改用默认值：{fields}。原始文件保留为 {path}";
    ConfigPartlyIgnoredNoBackup => "Some settings were invalid and use their defaults: {fields}. The original file could not be backed up.", "部分設定無效，已改用預設值：{fields}。無法備份原始檔案。", "部分设置无效，已改用默认值：{fields}。无法备份原始文件。";
    ConfigUnreadable => "Couldn't read settings; using defaults: {error}", "無法讀取設定，改用預設值：{error}", "无法读取设置，改用默认值：{error}";
    CleanImagesFailed => "Couldn't clean images: {error}", "無法清除圖片：{error}", "无法清理图片：{error}";

    // Version history.
    VersionHistory => "Version History", "版本紀錄", "版本历史";
    NoEarlierVersions => "No earlier versions yet. Floret keeps one when this note's text changes.", "還沒有先前的版本。這則筆記的文字變更時，Floret 會自動保留。", "还没有先前的版本。这条笔记的文字更改时，Floret 会自动保留。";
    VersionsUnreadable => "Couldn't read the earlier versions: {error}", "無法讀取先前的版本：{error}", "无法读取先前的版本：{error}";
    RestoreVersion => "Restore This Version", "還原此版本", "恢复此版本";

    // Tiles and quick notes.
    PinToDesktop => "Pin to Desktop", "釘選到桌面", "固定到桌面";
    OpenInMainWindow => "Open in Main Window", "在主視窗中開啟", "在主窗口中打开";
    EditInPlace => "Edit Here", "在此編輯", "在此编辑";
    DoneEditing => "Finish Editing", "完成編輯", "完成编辑";
    SaveAndClose => "Save & Close", "儲存並關閉", "保存并关闭";
    EmptyNote => "Empty note", "空白筆記", "空白笔记";
    TileOpacityChanged => "Tile opacity: {percent}%", "磁貼不透明度：{percent}%", "磁贴不透明度：{percent}%";
    TileMarkdownOn => "Tiles now render Markdown", "磁貼現在會轉譯 Markdown", "磁贴现在会渲染 Markdown";
    TileMarkdownOff => "Tiles now show the Markdown source", "磁貼現在顯示 Markdown 原始碼", "磁贴现在显示 Markdown 源码";
    RollUpTile => "Roll Up", "收起磁貼", "收起磁贴";
    ExpandTile => "Expand", "展開磁貼", "展开磁贴";

    // Links between notes.
    LinkToNote => "Link to a Note…", "連結到筆記…", "链接到笔记…";
    LinkPickerPlaceholder => "Which note to link to?", "要連結到哪一則筆記？", "要链接到哪条笔记？";
    PaletteHintLink => "Link / Unlink", "連結／取消連結", "链接/取消链接";
    LinkedToNote => "Linked to “{title}”", "已連結到「{title}」", "已链接到“{title}”";
    LinkRemoved => "No longer linked to “{title}”", "已取消到「{title}」的連結", "已取消到“{title}”的链接";
    LinkIsInText => "The link to “{title}” is in the text of the note. Edit that to remove it.", "到「{title}」的連結寫在筆記的文字裡，請編輯文字來移除。", "到“{title}”的链接写在笔记的文字里，请编辑文字来移除。";
    CopyLink => "Copy Link", "複製連結", "复制链接";
    LinkedNotes => "Linked Notes", "相連的筆記", "相连的笔记";
    LinksTo => "Links to", "連結到", "链接到";
    LinkedFrom => "Linked from", "連結自", "链接自";
    LinkGoesTo => "Links to “{title}”", "連結到「{title}」", "链接到“{title}”";
    LinkComesFrom => "Linked from “{title}”", "連結自「{title}」", "链接自“{title}”";
    LinkGoesBothWays => "“{title}” and this note link to each other", "與「{title}」互相連結", "与“{title}”互相链接";
    LinkIsAmbiguous => "Several notes are called “{title}”. Copy a link from the menu of the one you mean.", "有多則筆記叫作「{title}」。請從目標筆記的選單複製連結。", "有多条笔记叫作“{title}”。请从目标笔记的菜单复制链接。";
    LinkLeadsNowhere => "The linked note no longer exists.", "連結的筆記已不存在。", "链接的笔记已不存在。";

    // Links between tiles, an experiment.
    Experiments => "Experiments", "實驗功能", "实验功能";
    TileLinks => "Links Between Tiles", "磁貼連結", "磁贴链接";
    TileLinksHint => "Drag the link icon at the bottom of a tile onto another tile. Linked tiles light up together, and each opens the other.", "將磁貼底部的連結圖示拖到另一張磁貼上。相連的磁貼會一起亮起，也能互相開啟。", "将磁贴底部的链接图标拖到另一张磁贴上。相连的磁贴会一起亮起，也能互相打开。";
    TileLinkResonance => "Light Up Linked Tiles", "點亮相連的磁貼", "点亮相连的磁贴";
    TileLinkResonanceHint => "Tiles linked with the one in front get a frame. So do those linked with a tile while the pointer rests on its title or its links.", "與最前面的磁貼相連的磁貼會顯示外框；游標停在某張磁貼的標題或連結列上時也是如此。", "与最前面的磁贴相连的磁贴会显示外框；鼠标停在某张磁贴的标题或链接栏上时也是如此。";
    TileSnapping => "Snapping Tiles", "磁貼靠齊", "磁贴靠齐";
    TileSnappingHint => "A tile that you let go near another one or the edge of the screen lines up with it. Hold Alt (Shift on a Mac) to place it freely.", "在其他磁貼或螢幕邊緣附近放開磁貼時，它會自動靠齊。按住 Alt（Mac 為 Shift）即可自由擺放。", "在其他磁贴或屏幕边缘附近松开磁贴时，它会自动靠齐。按住 Alt（Mac 为 Shift）即可自由摆放。";
    LinkTiles => "Link", "連結", "链接";
    RemoveLink => "Remove Link", "取消連結", "取消链接";
    LinkedInText => "Linked in the Text", "已在文字中連結", "已在文字中链接";
    LinkStripHint => "Drag onto another tile to link", "拖到另一張磁貼即可連結", "拖到另一张磁贴即可链接";
    LinkHandleHint => "Drag onto another tile to link it, or click to choose", "拖到另一張磁貼即可連結，或點擊選擇", "拖到另一张磁贴即可链接，或点击选择";
    LinkHandleClickHint => "Choose the tiles to link", "選擇要連結的磁貼", "选择要链接的磁贴";
    GatherTiles => "Gather Linked Tiles", "收攏相連的磁貼", "收拢相连的磁贴";

    // In-app keyboard shortcuts (cheat sheet rows and groups).
    CommandPalette => "Command Palette", "命令面板", "命令面板";
    CommandPalettePlaceholder => "Search notes or type > for commands…", "搜尋筆記，或輸入 > 執行命令…", "搜索笔记，或输入 > 执行命令…";
    CommandPaletteNoResults => "No matching notes or commands", "找不到符合的筆記或命令", "没有匹配的笔记或命令";
    PaletteNewQuickNote => "New Quick Note", "新增快速筆記", "新建快速笔记";
    PaletteModeEdit => "View: Edit", "檢視：編輯", "视图：编辑";
    PaletteModeSplit => "View: Split", "檢視：分割", "视图：分栏";
    PaletteModePreview => "View: Preview", "檢視：預覽", "视图：预览";
    PaletteThemeFloret => "Theme: Floret", "主題：Floret", "主题：Floret";
    PaletteThemeKohakuGems => "Theme: Kohaku Gems", "主題：Kohaku Gems", "主题：Kohaku Gems";
    PaletteColorModeSystem => "Color Mode: System", "深淺模式：跟隨系統", "深浅模式：跟随系统";
    PaletteColorModeLight => "Color Mode: Light", "深淺模式：淺色", "深浅模式：浅色";
    PaletteColorModeDark => "Color Mode: Dark", "深淺模式：深色", "深浅模式：深色";
    PaletteKindCommand => "Command", "命令", "命令";
    PaletteHintNavigate => "Navigate", "移動", "移动";
    PaletteHintSelect => "Select", "選擇", "选择";
    PaletteHintCommands => "Commands", "僅命令", "仅命令";
    KeyboardShortcuts => "Keyboard Shortcuts", "鍵盤快捷鍵", "键盘快捷键";
    ZoomIn => "Zoom In", "放大介面", "放大界面";
    ZoomOut => "Zoom Out", "縮小介面", "缩小界面";
    ZoomReset => "Reset Zoom", "重設縮放", "重置缩放";
    SearchNotes => "Search Notes", "搜尋筆記", "搜索笔记";
    PreviousNote => "Previous Note", "上一則筆記", "上一条笔记";
    NextNote => "Next Note", "下一則筆記", "下一条笔记";
    EditTitle => "Edit Title", "編輯標題", "编辑标题";
    ToggleSidebar => "Show / Hide Sidebar", "顯示／隱藏側邊欄", "显示/隐藏侧边栏";
    TogglePinNote => "Pin to Top / Unpin", "置頂／取消置頂", "置顶/取消置顶";
    CloseWindow => "Close Window", "關閉視窗", "关闭窗口";
    NoteColorSeries => "Note Color, in Palette Order", "筆記顏色（依色盤順序）", "笔记颜色（按色板顺序）";
    ToggleEditing => "Start or Finish Editing", "開始或完成編輯", "开始或完成编辑";
    ToggleTileShade => "Roll Up / Expand", "收起／展開磁貼", "收起/展开磁贴";
    IncreaseOpacity => "Increase Opacity", "提高不透明度", "提高不透明度";
    DecreaseOpacity => "Decrease Opacity", "降低不透明度", "降低不透明度";
    ShortcutGroupApp => "Application", "應用程式", "应用程序";
    ShortcutGroupMain => "Main Window", "主視窗", "主窗口";
    ShortcutGroupTile => "Desktop Tile", "桌面磁貼", "桌面磁贴";
    ShortcutGroupEditor => "Markdown Editor", "Markdown 編輯器", "Markdown 编辑器";
    GlobalShortcuts => "System-wide Shortcuts", "全域快捷鍵", "全局快捷键";
    InAppShortcutsHint => "In-app shortcuts work while a Floret window is active. A focused text field keeps its own editing keys.", "應用程式內快捷鍵在 Floret 視窗為作用中時可用；輸入框取得焦點時，其編輯按鍵優先。", "应用内快捷键在 Floret 窗口处于活动状态时可用；输入框获得焦点时，其编辑按键优先。";

    // Settings.
    LanguageHint => "“System Default” follows your OS language.", "「跟隨系統」會使用作業系統的語言。", "“跟随系统”会使用操作系统的语言。";
    LaunchAtLoginHint => "Starts quietly in the tray and reopens your desktop tiles.", "登入後在系統匣中安靜啟動，並重新開啟桌面磁貼。", "登录后在托盘中静默启动，并重新打开桌面磁贴。";
    CloseToTrayHint => "Keep Floret running in the tray after closing the main window.", "關閉主視窗後，Floret 仍在系統匣中執行。", "关闭主窗口后，Floret 仍在托盘中运行。";
    NoTrayHint => "No system tray is available on this desktop.", "此桌面環境沒有可用的系統匣。", "此桌面环境没有可用的托盘。";
    TileOpacityHint => "Text stays fully opaque; only the paper becomes translucent.", "文字維持不透明，只有紙張背景會變得半透明。", "文字保持不透明，只有纸张背景会变得半透明。";
    TileLayersUnavailable => "This desktop can't keep tiles above or below other windows.", "此桌面環境無法讓磁貼保持在其他視窗上方或下方。", "此桌面环境无法让磁贴保持在其他窗口上方或下方。";
    ShortcutsHint => "System-wide shortcuts work even when Floret is in the background.", "全域快捷鍵在 Floret 位於背景時也能使用。", "全局快捷键在 Floret 位于后台时也能使用。";
    ShortcutsUnavailable => "Global shortcuts are unavailable on this system; changes are saved for later.", "此系統無法使用全域快捷鍵；變更會先保存起來。", "此系统无法使用全局快捷键；更改会先保存下来。";
    ShortcutRecord => "Record", "錄製", "录制";
    ShortcutClear => "Disable", "停用", "停用";
    ShortcutSaved => "Shortcut saved", "快捷鍵已儲存", "快捷键已保存";
    ShortcutNeedsModifier => "Add Ctrl, Alt, Shift or Cmd/Win to the key.", "請搭配 Ctrl、Alt、Shift 或 Cmd/Win 鍵。", "请搭配 Ctrl、Alt、Shift 或 Cmd/Win 键。";
    ShortcutNotRegistered => "Not active: the system did not accept this shortcut. Record it again to retry.", "尚未生效：系統未接受此快捷鍵。重新錄製即可再試一次。", "尚未生效：系统未接受此快捷键。重新录制即可重试。";
    ImageFormatUnsupported => "unsupported image format", "不支援的圖片格式", "不支持的图片格式";
    ShortcutUnsupportedKey => "This key can't be used in a global shortcut.", "此按鍵無法用於全域快捷鍵。", "此按键无法用于全局快捷键。";
    ShortcutInUse => "Already used by “{action}”.", "已被「{action}」使用。", "已被“{action}”使用。";
    ShortcutRejected => "Couldn't use this shortcut: {error}", "無法使用此快捷鍵：{error}", "无法使用此快捷键：{error}";
    DataDirectoryHint => "Notes are plain .md files; images and metadata sit beside them.", "筆記是純 .md 檔案，圖片與中繼資料存放在旁邊。", "笔记是纯 .md 文件，图片和元数据存放在旁边。";
    MigrateDataDirectory => "Move Data Folder", "移動資料目錄", "移动数据文件夹";
    ChooseFolder => "Choose Folder…", "選擇資料夾…", "选择文件夹…";
    CleanNow => "Clean Up", "立即清除", "立即清理";
    MigrateDataHint => "Copies everything into an empty folder and switches to it. The old folder is kept.", "將所有資料複製到空的資料夾並切換過去，舊資料夾會保留。", "将所有数据复制到空文件夹并切换过去，旧文件夹会保留。";
    CleanUnusedImagesHint => "Moves images that no note uses to the trash.", "將沒有任何筆記使用的圖片移至垃圾桶。", "将没有任何笔记使用的图片移至回收站。";

    // Updates. Placeholders: `{version}`, `{size}`, `{percent}`, `{error}`.
    Updates => "Updates", "更新", "更新";
    CheckForUpdates => "Check for Updates", "檢查更新", "检查更新";
    CheckNow => "Check Now", "立即檢查", "立即检查";
    CheckingForUpdates => "Looking for a new version…", "正在尋找新版本…", "正在查找新版本…";
    UpToDate => "This is the newest version.", "目前已是最新版本。", "当前已是最新版本。";
    UpdateAvailable => "Version {version} is available ({size} MB).", "有新版本 {version}（{size} MB）。", "有新版本 {version}（{size} MB）。";
    UpdateAvailableByHand => "Version {version} is available.", "有新版本 {version}。", "有新版本 {version}。";
    UpdateNotPackaged => "This copy was not installed from one of Floret's packages, so please update it the way you got it.", "這份 Floret 不是用官方安裝包安裝的，請以原本取得的方式更新。", "这份 Floret 不是用官方安装包安装的，请以原来获取的方式更新。";
    UpdateTranslocated => "macOS runs Floret from a temporary place. Move it to the Applications folder and open it from there; then it can update itself.", "macOS 目前從暫存位置執行 Floret。請先把它移到「應用程式」資料夾並從那裡開啟，之後就能自行更新。", "macOS 目前从临时位置运行 Floret。请先把它移到“应用程序”文件夹并从那里打开，之后就能自行更新。";
    UpdateNoPackage => "There is no ready-made package for this system.", "這個系統沒有現成的安裝包。", "此系统没有现成的安装包。";
    UpdateNotWritable => "Floret can't replace itself in this folder, so please download the new version.", "Floret 無法更換這個資料夾中的檔案，請自行下載新版本。", "Floret 无法替换此文件夹中的文件，请自行下载新版本。";
    UpdateNow => "Update", "更新", "更新";
    UpdateDownloading => "Downloading version {version}… {percent}%", "正在下載版本 {version}…{percent}%", "正在下载版本 {version}…{percent}%";
    UpdateReady => "Version {version} is ready. Floret saves your notes and restarts.", "版本 {version} 已準備就緒。Floret 會先儲存筆記，再重新啟動。", "版本 {version} 已准备就绪。Floret 会先保存笔记，再重新启动。";
    RestartNow => "Restart Now", "立即重新啟動", "立即重新启动";
    UpdateInstalling => "Installing version {version}…", "正在安裝版本 {version}…", "正在安装版本 {version}…";
    UpdateFailed => "Couldn't update: {error}", "無法更新：{error}", "无法更新：{error}";
    UpdateCheckFailed => "Couldn't look for a new version: {error}", "無法檢查新版本：{error}", "无法检查新版本：{error}";
    UpdateNotSaved => "Some text can't be saved right now, so Floret doesn't restart yet. Please try again in a moment.", "目前有文字尚未儲存，所以 Floret 還不能重新啟動。請稍後再試一次。", "目前有文字尚未保存，所以 Floret 还不能重新启动。请稍后再试。";
    UpdateDone => "Floret is now version {version}", "Floret 已更新至版本 {version}", "Floret 已更新到版本 {version}";
    UpdateHint => "New Version", "有新版本", "有新版本";
    UpdateHintReady => "Restart to Update", "重新啟動以更新", "重新启动以更新";
    WhatsNew => "What's New", "更新內容", "更新内容";
    OpenDownloadPage => "Open Download Page", "開啟下載頁面", "打开下载页面";
    TryAgain => "Try Again", "再試一次", "重试";
    CheckAutomatically => "Check Automatically", "自動檢查", "自动检查";
    CheckAutomaticallyHint => "Asks GitHub once a day whether there is a new version. Floret downloads nothing until you choose to update.", "每天向 GitHub 詢問一次是否有新版本。在您選擇更新之前，Floret 不會下載任何東西。", "每天向 GitHub 询问一次是否有新版本。在您选择更新之前，Floret 不会下载任何内容。";

    // Appearance: theme, UI scale and fonts.
    ThemeHint => "Colors, corners and fonts of all windows, and the papers of notes.", "所有視窗的顏色、圓角與字型，以及筆記的紙張。", "所有窗口的颜色、圆角和字体，以及笔记的纸张。";
    ColorMode => "Color Mode", "深淺模式", "深浅模式";
    UiScale => "Interface Scale", "介面縮放", "界面缩放";
    UiScaleHint => "Sizes text, controls and windows together. Ctrl/Cmd with =, - or 0 also works in any window.", "一併調整文字、控制項與視窗的大小。在任何視窗按 Ctrl/Cmd 搭配 =、- 或 0 也可調整。", "同时调整文字、控件和窗口的大小。在任何窗口按 Ctrl/Cmd 加 =、- 或 0 也可调整。";
    UiScaleChanged => "Interface scale: {percent}%", "介面縮放：{percent}%", "界面缩放：{percent}%";
    UiFont => "Interface Font", "介面字型", "界面字体";
    UiFontHint => "Menus, labels and the text of rendered notes.", "選單、標籤與筆記預覽的內文。", "菜单、标签和笔记预览的正文。";
    EditorFont => "Editor Font", "編輯器字型", "编辑器字体";
    EditorFontHint => "The note editor and code in rendered notes.", "筆記編輯器與筆記預覽中的程式碼。", "笔记编辑器和笔记预览中的代码。";
    FontSystemDefault => "System Default", "系統預設", "系统默认";
    FontThemeDefault => "{font} (Theme)", "{font}（主題）", "{font}（主题）";
    FontNotInstalled => "{font} (not installed)", "{font}（未安裝）", "{font}（未安装）";
    FontsLoading => "Loading fonts…", "正在載入字型…", "正在加载字体…";
    SearchFonts => "Search fonts…", "搜尋字型…", "搜索字体…";
    NoMatchingFonts => "No matching fonts", "找不到符合的字型", "没有匹配的字体";
    UseDefaultFont => "Use the default", "改用預設字型", "改用默认字体";

    // Note colors.
    PaperTint => "Paper Tint", "紙張濃淡", "纸张浓淡";
    PaperTintHint => "How strongly the paper of notes shows their color.", "筆記紙張顏色的深淺。", "笔记纸张颜色的深浅。";
    CustomColor => "Custom Color", "自訂顏色", "自定义颜色";
    // The entry in the palettes and the "Color" menu that opens the former.
    CustomColorMenu => "Custom Color…", "自訂顏色…", "自定义颜色…";
    ColorHue => "Hue", "色相", "色相";
    ColorSaturation => "Saturation", "飽和度", "饱和度";
    ColorLightness => "Lightness", "明度", "明度";
    ColorCode => "Code", "色碼", "色码";
    PaperSample => "Notes read like this.", "筆記看起來像這樣。", "笔记看起来像这样。";
    OwnColors => "My Colors", "我的顏色", "我的颜色";
    NoOwnColors => "The colors you make stay here.", "調出的顏色會留在這裡。", "调出的颜色会留在这里。";
    ForgetOwnColor => "Remove This Color", "移除這個顏色", "移除这个颜色";
    Done => "Done", "完成", "完成";

    // About.
    AboutTagline => "Lightweight local-first Markdown notes & desktop tiles", "輕巧、本機優先的 Markdown 筆記與桌面磁貼", "轻巧、本地优先的 Markdown 笔记与桌面磁贴";
    AboutAcknowledgements => "Acknowledgements", "致謝", "致谢";
    AboutFloralCredit => "Floret's look and feel is inspired by Floral Notepaper by Achilng, released under the MIT License.", "Floret 的外觀與操作靈感來自 Achilng 的 Floral Notepaper（MIT 授權）。", "Floret 的外观与操作灵感来自 Achilng 的 Floral Notepaper（MIT 许可）。";
    AboutLicenseLink => "License", "授權條款", "许可证";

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

    // Integrations. Placeholders: `{path}`, `{folder}`, `{file}`, `{command}`, `{error}`.
    Integrations => "Integrations", "整合", "集成";
    CliMissing => "This copy of Floret has no command line program: {error}", "這份 Floret 沒有附帶命令列程式：{error}", "此 Floret 未附带命令行程序：{error}";
    IntegrationChecking => "Checking…", "正在檢查…", "正在检查…";
    CommandLine => "Command Line", "命令列", "命令行";
    CommandLineHint => "Use your notes in a terminal and in scripts.", "在終端機和指令碼中使用您的筆記。", "在终端和脚本中使用您的笔记。";
    CommandLineReady => "Ready: type floret-cli in a new terminal window.", "可以使用：在新的終端機視窗中輸入 floret-cli。", "可以使用：在新的终端窗口中输入 floret-cli。";
    CommandLineOther => "Terminals start another copy, which comes first on the PATH: {path}", "終端機會啟動 PATH 中順序在前的另一份程式：{path}", "终端会启动 PATH 中顺序在前的另一份程序：{path}";
    CommandLineFolder => "The folder {folder} is not on the PATH of your shell yet.", "資料夾 {folder} 還不在您 shell 的 PATH 中。", "文件夹 {folder} 还不在您 shell 的 PATH 中。";
    CommandLineNowhere => "Not on the PATH, so terminals can't find it.", "還不在 PATH 中，所以終端機找不到它。", "还不在 PATH 中，所以终端找不到它。";
    PathLineForFile => "Add this line to {file}, then open a new terminal window:", "將這一行加入 {file}，然後開啟新的終端機視窗：", "将这一行添加到 {file}，然后打开新的终端窗口：";
    PathLineOnce => "Run this once, then open a new terminal window:", "執行一次這個命令，然後開啟新的終端機視窗：", "运行一次此命令，然后打开新的终端窗口：";
    AddToPath => "Add", "加入", "添加";
    RemoveFromPath => "Remove", "移除", "移除";
    AiTools => "AI Tools (MCP)", "AI 工具（MCP）", "AI 工具（MCP）";
    AiToolsHint => "A connected tool can search, read and change your notes. What it reads goes to the AI service it uses.", "連接後，工具可以搜尋、讀取和修改您的筆記。它讀取的內容會傳送到它所使用的 AI 服務。", "连接后，工具可以搜索、读取和修改您的笔记。它读取的内容会发送到它所使用的 AI 服务。";
    ClientNotInstalled => "Not found on this computer.", "在這台電腦上找不到。", "在此电脑上未找到。";
    ClientNotConnected => "Not connected.", "尚未連接。", "尚未连接。";
    ClientConnected => "Connected. New sessions can use your notes.", "已連接。新的工作階段可以使用您的筆記。", "已连接。新的会话可以使用您的笔记。";
    ClientElsewhere => "Connected to another program: {command}", "已連接到另一個程式：{command}", "已连接到另一个程序：{command}";
    Connect => "Connect", "連接", "连接";
    Disconnect => "Disconnect", "中斷連接", "断开连接";
    OtherAiTools => "Other Tools", "其他工具", "其他工具";
    OtherAiToolsHint => "Copies the configuration that most MCP clients take in their settings file.", "複製大多數 MCP 用戶端可以在設定檔中使用的內容。", "复制大多数 MCP 客户端可以在配置文件中使用的内容。";
    Copy => "Copy", "複製", "复制";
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
    fn chinese_scripts_are_not_mixed() {
        for key in AppText::ALL {
            for locale in Locale::ALL {
                if let Some(c) = locale.foreign_script_char(key.get(locale)) {
                    panic!("{key:?}: {locale:?} contains {c:?} from the other script");
                }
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
