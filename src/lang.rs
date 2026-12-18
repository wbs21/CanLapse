//! 极简 i18n：中英两套文案 + 跟随系统语言（默认英文）。
//!
//! 设计取舍（v1.1 需求）：
//! * **不做语言选择项**：启动时读系统 UI 语言，中文系统用中文，其余一律英文；
//! * 字典就是一个 `enum` + 一张 `(en, zh)` 表，新增文案只加一行；
//! * 带变量的文案用 `{}` 占位，`f()` 顺序填充 —— 够用且不引入格式化依赖；
//! * 字体不打包：英文用系统 Segoe UI、中文用 Microsoft YaHei UI（Win10/11 自带），
//!   缺字时由系统字体链接自动回退，包体不增加。
//!
//! 调试/测试可用环境变量 `CANLAPSE_LANG=en|zh` 强制指定（不是给用户的 UI 选项）。

use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Zh,
}

static LANG: OnceLock<Lang> = OnceLock::new();

/// 当前语言（首次调用时根据系统语言/环境变量确定）
pub fn lang() -> Lang {
    *LANG.get_or_init(detect)
}

fn detect() -> Lang {
    // 1) 调试覆盖
    if let Ok(v) = std::env::var("CANLAPSE_LANG") {
        let v = v.trim().to_ascii_lowercase();
        if v.starts_with("zh") {
            return Lang::Zh;
        }
        if v.starts_with("en") {
            return Lang::En;
        }
    }
    // 2) 系统 UI 语言：中文（简/繁）→ 中文，其余 → 英文
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() } as u32;
    let primary = id & 0x3FF; // LANGID 低 10 位为主语言
    if primary == 0x04 {
        Lang::Zh
    } else {
        Lang::En
    }
}

macro_rules! keys {
    ($( $variant:ident => ($en:expr, $zh:expr $(,)?) ),* $(,)?) => {
        /// 全部界面文案的键
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum K { $($variant),* }

        impl K {
            fn pair(self) -> (&'static str, &'static str) {
                match self { $(K::$variant => ($en, $zh)),* }
            }
        }
    };
}

keys! {
    // ---- 主窗口 ----
    Subtitle        => ("Canvas Timelapse Recorder", "画布缩时录屏"),
    CanvasWindowMode => ("🎯 Select Canvas Window", "🎯 选择画布窗口"),
    HowToLocate     => ("❓ How to Locate", "❓ 如何定位窗口"),
    FrameDensity    => ("Frame density", "帧密度"),
    Sensitivity     => ("Change sensitivity", "画面检测灵敏度"),
    SensHint        => ("Larger canvas = stricter", "画布越大，要求越高。"),
    AutoClean       => ("Delete cache after successful finalize", "整理成功自动清理缓存"),
    CleanCache      => ("Clean Cache", "手动清理缓存"),
    OpenVideoFolder => ("Open Video Folder", "打开视频文件夹"),
    StartRecording  => ("Start Recording", "开始录制"),
    RecordingHint   => ("Recording… use the floating bar: pause / mark / stop", "录制中…用悬浮条：暂停 / 标记 / 停止"),
    Preparing       => ("Preparing MP4…", "正在准备 MP4…"),
    ExportingStatus => ("Finalizing… {} / {} frames", "正在整理 MP4… 已处理：{} / {} 帧"),
    CancelExport    => ("Cancel Finalize", "取消整理"),

    // 标题栏里的折叠头（默认折叠、不显示，仍翻译）
    HdrRecording    => ("Recording", "录制参数"),
    HdrExport       => ("Export", "导出视频参数"),
    HdrHistory      => ("Cached sessions", "历史缓存会话"),
    Reexport        => ("Re-export", "重新导出"),
    OpenFolder      => ("Open folder", "打开文件夹"),
    Delete          => ("Delete", "删除"),

    // 状态行
    StatusEmpty     => ("No canvas selected yet", "尚未选择画布窗口"),
    StatusOkPlain   => ("✅ Canvas selected ({})", "✅ 已选中画布窗口（{}）"),
    StatusCanvasWindow => ("✅ Canvas window ready ({})", "✅ 画布窗口已就绪（{}）"),
    GrabFailed      => ("Cannot capture this window: {}. Please pick again.", "无法抓取该窗口：{}　请重新拾取"),
    PickCanceled    => ("Picking canceled, please try again", "已取消拾取，请重新拾取"),
    PickInstr       => ("Click the canvas border; Esc to cancel", "请点击画布边框；Esc 取消"),
    PickHint        => ("Click the canvas border", "请点击画布边框"),
    CspCanvasTitle  => ("CLIP STUDIO PAINT canvas detected", "检测到 CSP 画布窗口"),
    CspCanvasHelp   => (
        "For complete-canvas capture, click Window → Canvas → New Window, then drag the new canvas tab out to create a floating second view.\n\n\
         Click View → Fit Window Size so the complete canvas fits in that window. Draw in the original window and select the second window for capture.\n\n\
         This keeps the complete canvas in frame and excludes canvas pan, zoom, and rotation.\n\n\
         If the current selection is already the fitted second view, you can continue. Otherwise choose No and select the second view.",
        "建议点击“窗口”-“画布”-“新建窗口”，并在标签页中拖拽，让第二画布视图浮动出来；再点击“视图”-“匹配窗口大小”，让完整画布呈现在第二窗口中。\n\n\
         在原窗口作画，选择第二窗口采集。这样可以保证全画布采集，并排除画布移动、缩放和旋转等操作。\n\n\
         如果当前选择已经是匹配窗口大小的第二画布视图，可以直接继续；否则请选择“否”，然后重新选择第二窗口。",
    ),
    ConfirmTitle    => ("Please confirm", "请确认"),
    AlreadyRunning  => ("CanLapse is already running (it may be minimized to the taskbar).", "CanLapse 已经在运行（可能被最小化到任务栏）。"),
    CanvasFallback  => ("canvas", "画布"),

    // 预览占位
    PreviewEmpty    => ("Preview\nshown after selecting a canvas window", "预览区域\n选择画布窗口后显示"),

    // 帧密度选项
    Fps1of5         => ("1 frame every 5 s", "每5秒录制1帧"),
    Fps1of2         => ("1 frame every 2 s", "每2秒录制1帧"),
    Fps1            => ("1 frame per second", "每秒录制1帧"),
    Fps2            => ("2 frames per second", "每秒录制2帧"),

    // ---- 消息框 ----
    Notice          => ("Notice", "提示"),
    CannotRecord    => ("Cannot record", "无法录制"),
    RecordingFailed => ("Recording failed", "录制失败"),
    RecordingEnded  => ("Recording ended", "录制结束"),
    CannotDelete    => ("Cannot delete", "无法删除"),
    DeleteFailed    => ("Delete failed", "删除失败"),
    PanelWarnTitle  => ("Check the canvas window", "检查画布窗口"),
    ExportInProgress => ("An export is still in progress. Please wait.", "视频合成仍在进行中，请稍候。"),

    PickFirst       => ("Select a canvas window first (🎯 Select Canvas Window).", "请先点【🎯 选择画布窗口】选择要录制的画布窗口。"),
    NoDwm           => ("Desktop composition (DWM) is off — thumbnail capture is unavailable.", "桌面合成（DWM）未开启，缩略图抓帧不可用。"),
    NoFrames        => ("No frames were saved this time (the picture may never have changed).", "这次没有保存到任何帧（画面可能始终没有变化）。"),
    SelectFirst     => ("Select a session in the list first.", "请先在列表里选择一个会话。"),
    BusyDelete      => ("A session that is recording or exporting cannot be deleted.", "正在录制或正在合成中的会话不能删除。"),
    BarFailed       => ("Cannot create the floating control bar. Recording was cancelled.", "无法创建悬浮控制条，录制已取消。"),
    ThreadTimeout   => ("The recording thread did not finish in time. Please close and reopen CanLapse.", "录制线程未能及时收尾，请关闭并重新打开 CanLapse。"),
    DeleteConfirm   => ("Delete session “{}” and all of its cached data?", "确定删除会话「{}」及其全部缓存数据吗？"),

    // 帮助正文（优先打开随包 PDF；PDF 不在时回退到这份文本）
    HelpTitle       => ("CanLapse capture guide", "CanLapse 窗口采集方法提升"),
    HelpBody        => (
        "SAI2 dual-view capture:\n\
         1. View → New Floating View. Resize the new view to match the canvas aspect ratio, then press Ctrl+0 to fit the canvas. This view is for recording only; do not pan, zoom, or rotate it. Larger view = sharper recording.\n\
         2. Click Select Canvas Window, click inside the recording view, align the region border to the canvas edges, then confirm.\n\
         3. Choose frame density (lower is better for long sessions) and change sensitivity (larger canvases need higher sensitivity).\n\
         4. Create another floating view for drawing. Drawing in it syncs to the first view; zooming or rotating the drawing view does not affect the recording view.\n\n\
         CSP dual-view capture:\n\
         1. Window → Always show canvas tabs. Drag the canvas tab out to float it, match the window aspect ratio to the canvas, press Ctrl+0.\n\
         2. Steps 2-3 are the same as SAI2.\n\
         3. Window → Canvas → New Window creates a synchronized second view. Draw in the new view and record the first view.\n\n\
         Krita dual-view capture:\n\
         1. Settings → Configure Krita → General → Window, choose Subwindow, then float the canvas; if it does not float, switch to Tabbed and back.\n\
         2. Steps 2-3 are the same as SAI2.\n\
         3. Window → New View, choose the canvas name, to create the second canvas window.\n\n\
         Photoshop:\n\
         Window → Arrange → New Window for xxx creates another window on the same document. It can float freely; zoom, layer visibility, and preview settings may differ while edits stay in sync.",
        "SAI2 双视图采集方法：\n\n\
         第一步：在视图下拉菜单，点击“新建浮动视图”。将新建的画布视图调整到合适大小，比例与画布比例一致。按 Ctrl+0，将画面充满视图窗口。这个是我们将要录制的窗口，窗口越大录制越清晰。此视图窗口只录制，不画画，不缩放旋转。\n\n\
         第二步：点击 CanLapse 的【选择画布窗口】按钮，出现窗口选择框，在刚刚设置好的画布窗口内点击选择。然后调整录制的边框，与画布边缘对齐。点击确认后，返回 CanLapse 主窗口。\n\n\
         第三步：调节每秒录制的帧数，长时间作画建议使用较低的帧数录制。调节画面检测灵敏度，这个就是检测画布上有没有新的修改；画布越大，要选越高灵敏度。\n\n\
         第四步：再次新建一个浮动视图。第一个浮动视图只用来录制，第二个浮动视图用来作画。第二个浮动视图的作画动作，会同步显示到第一个浮动视图上。第二个浮动视图缩放旋转，不影响第一个视图是完整画布。\n\n\
         CSP 双视图操作方法：\n\n\
         第一步：在下拉菜单【窗口】→【始终显示画布标签】，打上勾。在画布标签栏拖动标签，让画布窗口浮动。然后调整画布窗口比例，与画布比例一致，按 Ctrl+0，将画面充满视图窗口。\n\n\
         第二步、第三步与 SAI2 操作步骤一致。\n\n\
         第四步：下拉菜单【窗口】→【画布】→【新建窗口】，会生成同文件的同步视图，在这个视图窗口作画，第一个窗口录制视频。\n\n\
         Krita 双视图操作方法：\n\n\
         第一步：先在下拉菜单【设置】→【配置 Krita】→【窗口】，选择“子窗口”，这样就可以让画布窗口浮动出来。如果没有浮动出来，那么就切换回标签页，再切换回子窗口。\n\n\
         第二步、第三步与 SAI2 操作步骤一致。\n\n\
         第四步：在下拉菜单【窗口】→【新建视图】，选择画布的名字，就可以新建第二个画布窗口。\n\n\
         Photoshop：\n\n\
         菜单：窗口 → 排列 → 为 xxx 新建窗口。生成同一个文件的另一个文档窗口，可以浮动、自由摆放；缩放、图层可见性、预览设置可以不一样，编辑同步。",
    ),

    // ---- 合成弹窗 ----
    DlgTitle        => ("Export", "视频导出"),
    DlgExporting    => ("Finalizing video", "正在整理视频"),
    DlgDone         => ("Export complete", "导出完成"),
    DlgFrames       => ("Processed: {} / {} frames", "已处理：{} / {} 帧"),
    DlgDoneText     => ("Done: {} frames · {} MB · {}x{}\n{}", "导出完成：{} 帧 · {} MB · {}x{}\n{}"),
    DlgCanceledText => ("Cancelled: {} frames written, the file is still playable\n{}", "已取消整理：写入 {} 帧，文件仍可播放\n{}"),
    DlgFailedText   => ("Export failed: {}", "合成失败：{}"),

    // ---- 悬浮控制条 ----
    PauseBtn        => ("Pause", "暂停"),
    ResumeBtn       => ("Resume", "继续"),
    MarkBtn         => ("Mark", "标记"),
    StopBtn         => ("Stop", "停止"),
    BarFrames       => ("{} · {} frames", "{} · {} 帧"),
    BarFrameOne     => ("{} · 1 frame", "{} · 1 帧"),
    BarMarked       => ("{} marks", "{} 标记"),
    BarDropped      => ("{} dropped", "丢帧 {}"),
    BarBlank        => ("blank capture? check preview", "纯色抓帧？看预览"),
    BarPaused       => ("Paused", "已暂停"),
    BarBackToCanvas => ("Back to canvas to resume", "回到画布继续"),

    // ---- 会话列表 ----
    SessionItem     => ("{} ｜ {} frames", "{} ｜ {} 帧"),

    CloseBtn        => ("Close", "关闭"),

    // ---- 窗口录制区域选择浮层 ----
    RegionTitle     => ("Adjust recording region", "调整录制区域"),
    RegionHint      => ("Drag to move · drag edges/corners to resize · Enter OK · Esc Cancel", "拖动移动 · 拖动边角缩放 · Enter 确定 · Esc 取消"),
    RegionAuto      => ("Auto detect", "自动识别"),
    RegionAll       => ("Full window", "整个窗口"),
    RegionOk        => ("OK", "确定"),
    RegionCancel    => ("Cancel", "取消"),
    RegionSize      => ("{} × {} px", "{} × {} 像素"),
    AdjustRegionHint => ("Adjust the selection box", "请调整选择框"),
}

/// 取文案
pub fn s(k: K) -> &'static str {
    let (en, zh) = k.pair();
    match lang() {
        Lang::En => en,
        Lang::Zh => zh,
    }
}

/// 取带占位符的文案并按顺序填充（模板里用 `{}`）
pub fn f(k: K, args: &[&dyn std::fmt::Display]) -> String {
    fill(s(k), args)
}

pub fn fill(template: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    let mut idx = 0;
    while let Some(pos) = rest.find("{}") {
        out.push_str(&rest[..pos]);
        if let Some(a) = args.get(idx) {
            out.push_str(&a.to_string());
        } else {
            out.push_str("{}");
        }
        idx += 1;
        rest = &rest[pos + 2..];
    }
    out.push_str(rest);
    out
}

/// 界面字体族：英文用 Segoe UI，中文用 Microsoft YaHei UI（都随系统，不打包字体）
pub fn ui_font_face() -> &'static str {
    match lang() {
        Lang::En => "Segoe UI",
        Lang::Zh => "Microsoft YaHei UI",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 填充占位符按顺序() {
        let out = fill("/{}/{}/{}", &[&1, &"a", &2.5]);
        assert_eq!(out, "/1/a/2.5");
    }

    #[test]
    fn 参数不足时保留占位符() {
        assert_eq!(fill("{} + {}", &[&1]), "1 + {}");
    }

    #[test]
    fn 中英文案都不为空() {
        for k in [
            K::CanvasWindowMode,
            K::StartRecording,
            K::CleanCache,
            K::OpenVideoFolder,
            K::DlgExporting,
            K::PauseBtn,
        ] {
            let (en, zh) = k.pair();
            assert!(!en.is_empty());
            assert!(!zh.is_empty());
            assert_ne!(en, zh);
        }
    }

    #[test]
    fn 带参数文案只使用顺序占位符() {
        // lang::fill 只认识 "{}"。模板里一旦出现 "{:.2}" 之类的格式说明，
        // 参数就会整体错位（v1.3 的导出完成弹窗踩过）。
        for k in [K::DlgDoneText, K::DlgCanceledText, K::DlgFailedText] {
            let (en, zh) = k.pair();
            for t in [en, zh] {
                assert!(!t.contains("{:"), "模板含不支持的格式占位符: {t}");
            }
        }
        let s = f(
            K::DlgDoneText,
            &[&12, &"1.25", &1920, &1080, &"D:\\out.mp4"],
        );
        assert!(s.contains("12") && s.contains("1.25") && s.contains("1920"));
        assert!(s.contains("out.mp4"));
    }

    #[test]
    fn 帮助正文不使用消息框不支持的标记() {
        let (en, zh) = K::HelpBody.pair();
        assert!(!en.contains("**") && !zh.contains("**"));
    }
}
