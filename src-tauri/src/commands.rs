use std::path::Path;
use std::process::Command;

use tauri::{AppHandle, Manager};

use crate::app_shortcuts;
use crate::window;

/// 设置主窗口是否置顶。
#[tauri::command]
pub fn window_set_always_on_top(app: AppHandle, always_on_top: bool) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "找不到主窗口".to_string())?;
    window
        .set_always_on_top(always_on_top)
        .map_err(|e| e.to_string())
}

/// 用 VSCode 打开指定路径（执行 `code <path>`）。
/// Windows 下 `code` 实为 `code.cmd`，需经 `cmd /C` 调用；
/// WorkHub 自身是无控制台的 GUI 进程，必须带 CREATE_NO_WINDOW，否则每调一次就闪一个黑框。
///
/// 注意：这里必须用 `#[cfg]` 属性分平台，不能用 `cfg!(...)` —— 后者是运行时布尔值，
/// 两个分支在所有平台上都要参与编译，macOS/Linux 上会因找不到 `std::os::windows` 而编译失败。
#[tauri::command]
pub fn open_in_vscode(path: String) -> Result<(), String> {
    spawn_vscode(&path)
        .map(|_| ())
        .map_err(|_| "未检测到 VSCode，请先安装或配置 code 命令".to_string())
}

#[cfg(target_os = "windows")]
fn spawn_vscode(path: &str) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    Command::new("cmd")
        .args(["/C", "code", path])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
}

#[cfg(not(target_os = "windows"))]
fn spawn_vscode(path: &str) -> std::io::Result<std::process::Child> {
    Command::new("code").arg(path).spawn()
}

/// 隐藏主窗口到托盘（Esc / 关闭按钮调用）。
#[tauri::command]
pub fn window_hide(app: AppHandle) -> Result<(), String> {
    window::hide_main_window(&app);
    Ok(())
}

#[tauri::command]
pub fn window_hide_spotlight(app: AppHandle) -> Result<(), String> {
    window::hide_spotlight_window(&app);
    Ok(())
}

#[tauri::command]
pub fn window_show_main(
    app: AppHandle,
    path: Option<String>,
    focus_search: bool,
) -> Result<(), String> {
    window::show_main_window(&app, focus_search, path.as_deref());
    Ok(())
}

#[tauri::command]
pub fn window_show_spotlight(app: AppHandle) -> Result<(), String> {
    window::show_spotlight_window(&app);
    Ok(())
}

#[tauri::command]
pub fn apply_startup_window(app: AppHandle, mode: String) -> Result<(), String> {
    window::apply_startup_window(&app, &mode);
    Ok(())
}

#[tauri::command]
pub fn sync_default_window_mode(mode: String) {
    window::set_default_window_mode(&mode);
}

#[tauri::command]
pub fn shortcut_reload(app: AppHandle, spotlight: String, main: String) -> Result<(), String> {
    crate::shortcut::register::reload(&app, spotlight, main).map_err(|e| e.to_string())
}

/// 返回用户实际在用的桌面目录（OneDrive / 本地 / 中文「桌面」）。
#[tauri::command]
pub fn resolve_desktop_dir() -> Option<String> {
    let profile = std::env::var("USERPROFILE").ok()?;
    let profile = Path::new(&profile);
    let candidates = [
        profile.join("Desktop"),
        profile.join("桌面"),
        profile.join("OneDrive").join("Desktop"),
        profile.join("OneDrive").join("桌面"),
    ];
    candidates
        .into_iter()
        .filter(|p| p.is_dir())
        .max_by_key(|p| std::fs::read_dir(p).map(|rd| rd.count()).unwrap_or(0))
        .map(|p| p.to_string_lossy().into_owned())
}

/// 扫描桌面、开始菜单等位置的快捷方式，供应用内选择器使用。
#[tauri::command]
pub fn list_app_shortcuts() -> Vec<app_shortcuts::AppShortcutItem> {
    app_shortcuts::list_app_shortcuts()
}

/// 启动快捷应用（.exe / .lnk / .url / .app 等）。
#[tauri::command]
pub fn launch_app(path: String) -> Result<(), String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("路径不能为空".to_string());
    }
    let p = Path::new(path);
    if !p.exists() {
        return Err("应用不存在或路径无效".to_string());
    }

    #[cfg(target_os = "windows")]
    {
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        // 快捷方式 / 互联网快捷方式（如 Steam 桌面项）用 Shell 打开
        if ext == "lnk" || ext == "url" {
            open::that(path).map_err(|_| "无法启动该应用".to_string())?;
        } else if matches!(ext.as_str(), "exe" | "bat" | "cmd" | "msi") {
            let mut cmd = Command::new(path);
            // 与快捷方式「起始位置」一致：exe 在其所在目录启动
            if let Some(dir) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                cmd.current_dir(dir);
            }
            cmd.spawn()
                .map_err(|_| "无法启动该应用".to_string())?;
        } else {
            open::that(path).map_err(|_| "无法启动该应用".to_string())?;
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        open::that(path).map_err(|_| "无法启动该应用".to_string())?;
    }

    Ok(())
}

/// 用系统默认程序打开本地文件或文件夹（绕过 opener 插件路径 scope 限制）。
#[tauri::command]
pub fn open_local_path(path: String) -> Result<(), String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("路径不能为空".to_string());
    }
    let p = Path::new(path);
    if !p.exists() {
        return Err("文件不存在或已被移动".to_string());
    }
    open::that(path).map_err(|_| "无法打开该文件".to_string())
}

/// 读取本地图片并返回 Data URL（供工具箱拖放图片等使用）。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageFilePayload {
    pub data_url: String,
    pub name: String,
    pub size: u64,
}

fn image_mime(ext: &str) -> Option<&'static str> {
    match ext {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "svg" => Some("image/svg+xml"),
        "ico" => Some("image/x-icon"),
        _ => None,
    }
}

#[tauri::command]
pub fn read_image_file(path: String) -> Result<ImageFilePayload, String> {
    use base64::Engine;

    let path = path.trim();
    if path.is_empty() {
        return Err("路径不能为空".to_string());
    }
    let p = Path::new(path);
    if !p.is_file() {
        return Err("不是有效的图片文件".to_string());
    }
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let mime = image_mime(&ext).ok_or_else(|| "不支持的图片格式".to_string())?;
    let bytes = std::fs::read(p).map_err(|e| format!("读取文件失败：{e}"))?;
    let size = bytes.len() as u64;
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    let name = p
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image")
        .to_string();
    Ok(ImageFilePayload {
        data_url: format!("data:{mime};base64,{b64}"),
        name,
        size,
    })
}

/// 将文本写入用户选择的备份文件路径。
#[tauri::command]
pub fn write_text_file(path: String, contents: String) -> Result<(), String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("路径不能为空".to_string());
    }
    std::fs::write(path, contents).map_err(|e| format!("写入文件失败：{e}"))
}

/// 读取用户选择的备份文件内容。
#[tauri::command]
pub fn read_text_file(path: String) -> Result<String, String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("路径不能为空".to_string());
    }
    std::fs::read_to_string(path).map_err(|e| format!("读取文件失败：{e}"))
}

// ───────────────────────── 表情包存储 ─────────────────────────
// 原图落在应用数据目录的 memes/（与 workhub.db 同级），SQLite 只存元数据与缩略图；
// 这样整个库的 wal_checkpoint / 导出导入不会被几 MB 的图片拖慢。

/// 单张表情包体积上限，防止误存超大文件。
const MEME_MAX_BYTES: usize = 20 * 1024 * 1024;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemeSaved {
    pub path: String,
    pub bytes: u64,
}

/// 表情包存放目录（不存在则创建）。
fn meme_dir() -> Result<std::path::PathBuf, String> {
    let dir = crate::startup_log::log_dir().ok_or_else(|| "找不到应用数据目录".to_string())?;
    let dir = dir.join("memes");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建表情目录失败：{e}"))?;
    Ok(dir)
}

/// 只允许字母数字与连字符的 id（前端用 crypto.randomUUID 生成），避免路径穿越。
fn meme_id_valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 格式白名单 + magic bytes 校验：不信任扩展名，避免把任意文件当图片落盘。
fn meme_ext_matches(ext: &str, bytes: &[u8]) -> bool {
    match ext {
        "png" => bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]),
        "jpg" | "jpeg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "gif" => bytes.starts_with(b"GIF8"),
        "webp" => bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        "bmp" => bytes.starts_with(b"BM"),
        _ => false,
    }
}

fn write_meme_bytes(id: &str, ext: &str, bytes: &[u8]) -> Result<MemeSaved, String> {
    if !meme_id_valid(id) {
        return Err("表情 ID 不合法".to_string());
    }
    let ext = ext.trim().trim_start_matches('.').to_lowercase();
    if bytes.is_empty() {
        return Err("图片内容为空".to_string());
    }
    if bytes.len() > MEME_MAX_BYTES {
        return Err("图片超过 20MB 上限".to_string());
    }
    if !meme_ext_matches(&ext, bytes) {
        return Err("图片格式与内容不匹配".to_string());
    }
    let dir = meme_dir()?;
    let path = dir.join(format!("{id}.{ext}"));
    std::fs::write(&path, bytes).map_err(|e| format!("保存表情图片失败：{e}"))?;
    Ok(MemeSaved {
        path: path.to_string_lossy().to_string(),
        bytes: bytes.len() as u64,
    })
}

/// 保存前端生成的图片（data URL 或裸 base64）到表情目录。
#[tauri::command]
pub fn meme_save(id: String, ext: String, data: String) -> Result<MemeSaved, String> {
    use base64::Engine;

    let raw = data.trim();
    let b64 = match raw.split_once(',') {
        Some((head, tail)) if head.starts_with("data:") => tail,
        _ => raw,
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|_| "图片数据不是合法的 base64".to_string())?;
    write_meme_bytes(&id, &ext, &bytes)
}

/// 把本地已有的图片文件直接复制进表情目录（比 base64 往返便宜）。
#[tauri::command]
pub fn meme_import_file(id: String, ext: String, src_path: String) -> Result<MemeSaved, String> {
    let src = Path::new(src_path.trim());
    if !src.is_file() {
        return Err("不是有效的图片文件".to_string());
    }
    let bytes = std::fs::read(src).map_err(|e| format!("读取文件失败：{e}"))?;
    write_meme_bytes(&id, &ext, &bytes)
}

/// 删除表情目录内的图片；只接受 memes/ 下的路径，避免越界删除任意文件。
#[tauri::command]
pub fn meme_delete(path: String) -> Result<(), String> {
    let dir = meme_dir()?;
    let target = Path::new(path.trim());
    let parent = target.parent().ok_or_else(|| "路径不合法".to_string())?;
    let canon_dir = dir
        .canonicalize()
        .map_err(|e| format!("表情目录不可用：{e}"))?;
    let canon_parent = parent
        .canonicalize()
        .map_err(|_| "表情目录不可用".to_string())?;
    if canon_dir != canon_parent {
        return Err("只能删除表情目录内的文件".to_string());
    }
    if target.exists() {
        std::fs::remove_file(target).map_err(|e| format!("删除失败：{e}"))?;
    }
    // 剪贴板用的 `.clip.png` 副本跟着删掉（见 paste_file_path）
    if let Some(stem) = target.file_stem().and_then(|s| s.to_str()) {
        if meme_id_valid(stem) {
            let _ = std::fs::remove_file(dir.join(format!("{stem}.clip.png")));
        }
    }
    Ok(())
}

/// 用系统文件管理器打开表情目录（设置页/表情页入口）。
#[tauri::command]
pub fn meme_open_dir() -> Result<(), String> {
    let dir = meme_dir()?;
    open::that(&dir).map_err(|_| "无法打开表情目录".to_string())
}

/// 剪贴板里 `CF_HDROP` 那条路径该指向哪个文件。
///
/// 网页上传控件是按**扩展名**校验类型的（贴吧只收 jpg/png/gif，遇到 webp 就报「不支持文件格式」），
/// 所以原图是这几种之一就直接指原文件（GIF 还能保留动图）；否则把已经重编码好的 PNG
/// 落成 `<id>.clip.png` 再指过去——网页拿到的就是一张 `xxx.png`，和拖一张 png 文件进去等价。
fn paste_file_path(original: Option<&Path>, png: Option<&[u8]>) -> Option<String> {
    const WEB_OK: [&str; 4] = ["png", "jpg", "jpeg", "gif"];
    if let Some(src) = original {
        if src.is_file() {
            let ext = src
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if WEB_OK.contains(&ext.as_str()) {
                return Some(src.to_string_lossy().to_string());
            }
        }
    }
    let bytes = png?;
    let stem = original
        .and_then(|src| src.file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or("meme");
    if !meme_id_valid(stem) {
        return None;
    }
    let target = meme_dir().ok()?.join(format!("{stem}.clip.png"));
    // 内容没变就不重写（同一张表情反复复制时省一次落盘）
    let same = std::fs::read(&target)
        .map(|old| old == bytes)
        .unwrap_or(false);
    if !same {
        std::fs::write(&target, bytes).ok()?;
    }
    Some(target.to_string_lossy().to_string())
}

/// 把表情写进剪贴板：位图（CF_DIBV5）+ 注册格式 PNG（真正的 PNG 字节）+
/// `CF_HDROP` 文件（指向 jpg/png/gif 原文件，或一张 `.clip.png` 副本），
/// 由 Rust 侧在**一次** OpenClipboard 里全部写完（见 clip_write）。
///
/// 像素由前端解好、按 base64 传进来：Tauri 的命令参数是 JSON，若像 Image.new 那样把
/// RGBA 像素当数字数组发，一张 500×500 的图就是一百万个数字，敲一次回车要卡好几秒。
///
/// 三份数据对应三种接收方：微信 / Word 读位图；网页上传控件认文件（且只看扩展名，
/// 见 [`paste_file_path`]）；其余读注册格式 PNG 的拿到的是一张 image/png。
/// 贴吧发贴页那种只收文件的输入框，前两种它都不认，只有 `CF_HDROP` 走得通。
#[tauri::command]
pub fn meme_copy_image_to_clipboard(
    width: u32,
    height: u32,
    rgba: String,
    png: Option<String>,
    path: Option<String>,
) -> Result<(), String> {
    use base64::Engine;

    if width == 0 || height == 0 {
        return Err("图片尺寸不合法".to_string());
    }
    let pixels = base64::engine::general_purpose::STANDARD
        .decode(rgba.trim())
        .map_err(|_| "像素数据不是合法的 base64".to_string())?;
    let png_from_js = match png.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(b64) => Some(
            base64::engine::general_purpose::STANDARD
                .decode(b64)
                .map_err(|_| "PNG 数据不是合法的 base64".to_string())?,
        ),
        None => None,
    };
    // 原图本身就是 PNG 时用原文件字节（保留原始压缩与透明），省一次重编码
    let original = path.as_deref().map(Path::new);
    let png_bytes = original
        .and_then(|src| std::fs::read(src).ok())
        .filter(|bytes| bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]))
        .or(png_from_js);
    let paste_path = paste_file_path(original, png_bytes.as_deref());
    clip_write::write_image(
        &pixels,
        width,
        height,
        png_bytes.as_deref(),
        paste_path.as_deref(),
    )
}

/// 剪贴板写入的最小实现：一次 OpenClipboard 里写完位图、注册格式 PNG 与 CF_HDROP 文件列表。
///
/// 为什么不用 arboard / clipboard-manager：它们的 `set_image` 把 RGBA 整块塞进 arboard，
/// 且无法同时写「原图 PNG 字节 + 位图 + 文件」（多次 `set()` 会互相覆盖剪贴板）。
#[cfg(windows)]
mod clip_write {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    /// CF_HDROP：文件路径列表（网页粘贴时浏览器会把它变成 clipboardData.files 里的文件）
    const CF_HDROP: u32 = 15;
    const CF_DIBV5: u32 = 17;
    const GMEM_MOVEABLE: u32 = 0x0002;
    /// BI_BITFIELDS：像素自带 RGBA 掩码（alpha 因此能保住）
    const BI_BITFIELDS: u32 = 3;
    /// LCS_sRGB：sRGB 色彩空间
    const LCS_SRGB: u32 = 0x7352_4742;
    /// LCS_GM_IMAGES：让接收方按「图像」意图映射色彩
    const LCS_GM_IMAGES: u32 = 4;
    /// 注册格式 PNG 的名字（UTF-16，含结尾的 0）
    const PNG_FORMAT_NAME: [u16; 4] = [0x50, 0x4E, 0x47, 0];

    /// BITMAPV5HEADER（124 字节）：字段顺序与 wingdi.h 一致。
    #[repr(C)]
    struct BitmapV5Header {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_pels_per_meter: i32,
        y_pels_per_meter: i32,
        clr_used: u32,
        clr_important: u32,
        red_mask: u32,
        green_mask: u32,
        blue_mask: u32,
        alpha_mask: u32,
        cs_type: u32,
        /// CIEXYZTRIPLE（36 字节）；cs_type 不是 LCS_CALIBRATED_RGB 时系统会忽略它
        endpoints: [u32; 9],
        gamma_red: u32,
        gamma_green: u32,
        gamma_blue: u32,
        intent: u32,
        profile_data: u32,
        profile_size: u32,
        reserved: u32,
    }

    const _: () = assert!(std::mem::size_of::<BitmapV5Header>() == 124);

    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, mem: *mut c_void) -> *mut c_void;
        fn RegisterClipboardFormatW(name: *const u16) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(mem: *mut c_void) -> i32;
        fn GlobalFree(mem: *mut c_void) -> *mut c_void;
    }

    /// 把一块字节塞进剪贴板；失败时自己释放内存，成功后所有权归系统。
    unsafe fn set_bytes(format: u32, bytes: &[u8]) -> Result<(), String> {
        let h_mem = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if h_mem.is_null() {
            return Err("分配剪贴板内存失败".to_string());
        }
        let ptr = GlobalLock(h_mem);
        if ptr.is_null() {
            GlobalFree(h_mem);
            return Err("锁定剪贴板内存失败".to_string());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
        GlobalUnlock(h_mem);
        if SetClipboardData(format, h_mem).is_null() {
            GlobalFree(h_mem);
            return Err("写入剪贴板失败".to_string());
        }
        Ok(())
    }

    /// CF_DIBV5 载荷 = BITMAPV5HEADER + 像素（自下而上的行序，每像素 B,G,R,A）。
    fn dib_v5_bytes(pixels: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
        let stride = width as usize * 4;
        let expected = stride * height as usize;
        if pixels.len() != expected {
            return Err(format!(
                "像素数据长度不匹配：期望 {expected}，实际 {}",
                pixels.len()
            ));
        }
        let header_size = std::mem::size_of::<BitmapV5Header>();
        let header = BitmapV5Header {
            size: header_size as u32,
            width: width as i32,
            height: height as i32,
            planes: 1,
            bit_count: 32,
            compression: BI_BITFIELDS,
            size_image: expected as u32,
            x_pels_per_meter: 0,
            y_pels_per_meter: 0,
            clr_used: 0,
            clr_important: 0,
            red_mask: 0x00ff_0000,
            green_mask: 0x0000_ff00,
            blue_mask: 0x0000_00ff,
            alpha_mask: 0xff00_0000,
            cs_type: LCS_SRGB,
            endpoints: [0; 9],
            gamma_red: 0,
            gamma_green: 0,
            gamma_blue: 0,
            intent: LCS_GM_IMAGES,
            profile_data: 0,
            profile_size: 0,
            reserved: 0,
        };

        let mut buf = vec![0u8; header_size + expected];
        // SAFETY: buf 长度不小于 header_size；write_unaligned 不要求对齐
        unsafe { (buf.as_mut_ptr() as *mut BitmapV5Header).write_unaligned(header) };
        // 负高度（自上而下）的行序 Word / WordPad 贴不出来，所以老老实实翻行
        for row in 0..height as usize {
            let src = &pixels[row * stride..(row + 1) * stride];
            let dst_start = header_size + (height as usize - 1 - row) * stride;
            let dst = &mut buf[dst_start..dst_start + stride];
            for x in 0..width as usize {
                let i = x * 4;
                dst[i] = src[i + 2];
                dst[i + 1] = src[i + 1];
                dst[i + 2] = src[i];
                dst[i + 3] = src[i + 3];
            }
        }
        Ok(buf)
    }

    /// CF_HDROP 载荷：20 字节 DROPFILES 头 + UTF-16LE 路径列表（每条以 0 结尾，末尾再补一个 0）。
    fn drop_files_bytes(paths: &[String]) -> Vec<u8> {
        const HEADER: usize = 20;
        let mut buf = vec![0u8; HEADER];
        // pFiles = 头长度；pt = 0,0；fNC = 0；fWide = 1（UTF-16）
        buf[0..4].copy_from_slice(&(HEADER as u32).to_le_bytes());
        buf[16..20].copy_from_slice(&1u32.to_le_bytes());
        for path in paths {
            for unit in std::ffi::OsStr::new(path).encode_wide() {
                buf.extend_from_slice(&unit.to_le_bytes());
            }
            buf.extend_from_slice(&[0, 0]);
        }
        buf.extend_from_slice(&[0, 0]);
        buf
    }

    pub fn write_image(
        pixels: &[u8],
        width: u32,
        height: u32,
        png: Option<&[u8]>,
        paste: Option<&str>,
    ) -> Result<(), String> {
        let dib = dib_v5_bytes(pixels, width, height)?;
        // 注册格式 PNG：网页粘贴时优先读这一份（拿到的是一张 image/png）。
        let png_bytes = png
            .filter(|bytes| bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]))
            .map(|bytes| bytes.to_vec());
        let files = paste.map(|path| drop_files_bytes(&[path.to_string()]));

        // 别的程序可能正占着剪贴板，短暂重试几次
        let mut opened = false;
        for _ in 0..10 {
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if !opened {
            return Err("剪贴板被其他程序占用".to_string());
        }

        let written = unsafe {
            EmptyClipboard();
            match set_bytes(CF_DIBV5, &dib) {
                Ok(()) => {
                    // 注册格式 PNG 与 CF_HDROP 都是加分项：写不进去也不影响位图已经可用
                    if let Some(bytes) = &png_bytes {
                        let format = RegisterClipboardFormatW(PNG_FORMAT_NAME.as_ptr());
                        if format != 0 {
                            let _ = set_bytes(format, bytes);
                        }
                    }
                    if let Some(list) = &files {
                        let _ = set_bytes(CF_HDROP, list);
                    }
                    Ok(())
                }
                Err(err) => Err(err),
            }
        };
        unsafe {
            CloseClipboard();
        }
        written
    }
}

#[cfg(not(windows))]
mod clip_write {
    pub fn write_image(
        _pixels: &[u8],
        _width: u32,
        _height: u32,
        _png: Option<&[u8]>,
        _paste: Option<&str>,
    ) -> Result<(), String> {
        Err("当前系统不支持剪贴板位图写入".to_string())
    }
}
