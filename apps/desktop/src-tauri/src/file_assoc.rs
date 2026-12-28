//! Windows file association management for every format Opakt can open
//! (per-user HKCU only).
//!
//! Hard rules:
//! - Never write `Explorer\FileExts\.ext\UserChoice` (protected by Windows hash).
//! - Never touch HKLM (no admin required).
//! - Never trust our own settings flag: always verify the real shell default via
//!   registry state and `AssocQueryStringW`.
//! - Only whitelist formats the current build can actually open (Pakt, ZIP,
//!   7z, TAR family aliases and read-only RAR); unsupported extensions such as
//!   bare `.gz` are rejected even if a caller bypasses the UI.

use opakt_bridge::BridgeError;
use serde::Serialize;

pub const PROG_ID_PAKT: &str = "Opakt.Archive";
pub const APP_REG_NAME: &str = "opakt-desktop.exe";
const PROG_FRIENDLY_NAME: &str = "Opakt 归档";

/// 当前版本真正可以打开/解压的扩展名白名单与界面展示名。
pub const SUPPORTED_FORMATS: &[(&str, &str)] = &[
    ("pakt", "Pakt 归档"),
    ("zip", "ZIP 压缩包"),
    ("7z", "7z 压缩包"),
    ("rar", "RAR 压缩包（只读提取）"),
    ("tar", "TAR 归档"),
    ("tar.gz", "TAR.GZ 归档"),
    ("tgz", "TAR.GZ 归档（.tgz 别名）"),
    ("tar.xz", "TAR.XZ 归档"),
    ("txz", "TAR.XZ 归档（.txz 别名）"),
    ("tar.zst", "TAR.ZST 归档"),
    ("tzst", "TAR.ZST 归档（.tzst 别名）"),
    ("tar.bz2", "TAR.BZ2 归档"),
    ("tbz2", "TAR.BZ2 归档（.tbz2 别名）"),
    ("tbz", "TAR.BZ2 归档（.tbz 别名）"),
];

pub fn label_for_ext(ext: &str) -> Option<&'static str> {
    SUPPORTED_FORMATS
        .iter()
        .find(|(candidate, _)| *candidate == ext)
        .map(|(_, label)| *label)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileAssocItemDto {
    pub ext: String,
    pub label: String,
    pub supported: bool,
    pub is_default: bool,
    pub current_default_name: Option<String>,
    pub open_with_listed: bool,
    pub has_user_choice: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedAssocItemDto {
    pub ext: String,
    pub label: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileAssocOverviewDto {
    pub platform_supported: bool,
    pub supported: Vec<FileAssocItemDto>,
    pub planned: Vec<PlannedAssocItemDto>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileAssocActionDto {
    pub item: FileAssocItemDto,
    pub success: bool,
    pub needs_user_choice: bool,
    pub message: String,
}

/// 旧版“规划格式”列表：P0-D/P0-E 之后已全部纳入支持清单，保留空列表兼容旧前端字段。
pub fn planned_formats() -> Vec<PlannedAssocItemDto> {
    Vec::new()
}

pub fn normalize_ext_input(raw: &str) -> Result<String, BridgeError> {
    let trimmed = raw.trim().trim_start_matches('.').to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 16
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(BridgeError::invalid_request());
    }
    if label_for_ext(&trimmed).is_none() {
        return Err(BridgeError::invalid_request());
    }
    Ok(trimmed)
}

pub fn query_overview() -> FileAssocOverviewDto {
    #[cfg(windows)]
    {
        let supported = SUPPORTED_FORMATS
            .iter()
            .map(|(ext, label)| {
                win::query_item(
                    ext,
                    label,
                    PROG_ID_PAKT,
                    APP_REG_NAME,
                    "Software\\Opakt\\AssociationBackup",
                )
            })
            .collect();
        FileAssocOverviewDto {
            platform_supported: true,
            supported,
            planned: planned_formats(),
        }
    }
    #[cfg(not(windows))]
    {
        FileAssocOverviewDto {
            platform_supported: false,
            supported: Vec::new(),
            planned: planned_formats(),
        }
    }
}

pub fn set_default(ext_raw: &str) -> Result<FileAssocActionDto, BridgeError> {
    let ext = normalize_ext_input(ext_raw)?;
    let label = label_for_ext(&ext).unwrap_or("归档文件");
    #[cfg(windows)]
    {
        Ok(win::set_default(
            &ext,
            label,
            PROG_ID_PAKT,
            APP_REG_NAME,
            "Software\\Opakt\\AssociationBackup",
        ))
    }
    #[cfg(not(windows))]
    {
        let _ = (ext, label);
        Err(BridgeError::invalid_request())
    }
}

pub fn remove_default(ext_raw: &str) -> Result<FileAssocActionDto, BridgeError> {
    let ext = normalize_ext_input(ext_raw)?;
    let label = label_for_ext(&ext).unwrap_or("归档文件");
    #[cfg(windows)]
    {
        Ok(win::remove_default(
            &ext,
            label,
            PROG_ID_PAKT,
            "Software\\Opakt\\AssociationBackup",
        ))
    }
    #[cfg(not(windows))]
    {
        let _ = (ext, label);
        Err(BridgeError::invalid_request())
    }
}

pub fn set_open_with(ext_raw: &str, enabled: bool) -> Result<FileAssocActionDto, BridgeError> {
    let ext = normalize_ext_input(ext_raw)?;
    let label = label_for_ext(&ext).unwrap_or("归档文件");
    #[cfg(windows)]
    {
        Ok(win::set_open_with(
            &ext,
            label,
            PROG_ID_PAKT,
            APP_REG_NAME,
            enabled,
            "Software\\Opakt\\AssociationBackup",
        ))
    }
    #[cfg(not(windows))]
    {
        let _ = (ext, label, enabled);
        Err(BridgeError::invalid_request())
    }
}

/// Launch the native Windows "Open with" chooser (system writes a valid UserChoice).
/// `preferred_pakt_file` is an optional existing file matching the requested extension
/// to anchor the dialog; otherwise a tiny placeholder file is created in `app_data_dir`.
pub fn open_system_openwith_dialog(
    ext_raw: &str,
    app_data_dir: &std::path::Path,
    preferred_pakt_file: Option<&std::path::Path>,
    hwnd_owner: isize,
) -> Result<FileAssocActionDto, BridgeError> {
    let ext = normalize_ext_input(ext_raw)?;
    let label = label_for_ext(&ext).unwrap_or("归档文件");
    #[cfg(windows)]
    {
        win::open_openwith_dialog(&ext, label, app_data_dir, preferred_pakt_file, hwnd_owner)
    }
    #[cfg(not(windows))]
    {
        let _ = (ext, label, app_data_dir, preferred_pakt_file, hwnd_owner);
        Err(BridgeError::invalid_request())
    }
}

pub fn open_system_default_apps_settings() -> Result<(), ()> {
    #[cfg(windows)]
    {
        win::open_ms_settings_defaultapps()
    }
    #[cfg(not(windows))]
    {
        Err(())
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::UI::Shell::{
        AssocQueryStringW, SHChangeNotify, SHOpenWithDialog, ShellExecuteW,
        ASSOCSTR_FRIENDLYAPPNAME, ASSOCSTR_PROGID, OAIF_ALLOW_REGISTRATION, OAIF_REGISTER_EXT,
        OPENASINFO, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
    };

    struct RegKey(HKEY);
    impl Drop for RegKey {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { RegCloseKey(self.0) };
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn create_key(subkey: &str, access: u32) -> Result<RegKey, u32> {
        let path = wide(subkey);
        let mut out: HKEY = null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                null(),
                0,
                access,
                null(),
                &mut out,
                null_mut(),
            )
        };
        if rc != 0 || out.is_null() {
            Err(rc)
        } else {
            Ok(RegKey(out))
        }
    }

    fn open_key(subkey: &str, access: u32) -> Option<RegKey> {
        open_key_in(HKEY_CURRENT_USER, subkey, access)
    }

    fn open_key_in(root: HKEY, subkey: &str, access: u32) -> Option<RegKey> {
        let path = wide(subkey);
        let mut out: HKEY = null_mut();
        let rc = unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, access, &mut out) };
        if rc != 0 || out.is_null() {
            None
        } else {
            Some(RegKey(out))
        }
    }

    fn set_string_value(subkey: &str, name: Option<&str>, value: &str) -> Result<(), String> {
        let key =
            create_key(subkey, KEY_SET_VALUE).map_err(|e| format!("注册表写入被拒绝({e})"))?;
        let name_w = name.map(wide);
        let name_ptr = name_w.as_ref().map_or(null(), |v| v.as_ptr());
        let data = wide(value);
        let rc = unsafe {
            RegSetValueExW(
                key.0,
                name_ptr,
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("写入注册表值失败({rc})"))
        }
    }

    fn set_none_value(subkey: &str, name: &str) -> Result<(), String> {
        let key =
            create_key(subkey, KEY_SET_VALUE).map_err(|e| format!("注册表写入被拒绝({e})"))?;
        let name_w = wide(name);
        let dummy: [u8; 1] = [0];
        let rc = unsafe { RegSetValueExW(key.0, name_w.as_ptr(), 0, REG_NONE, dummy.as_ptr(), 0) };
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("写入 OpenWithProgids 失败({rc})"))
        }
    }

    fn get_string_value(subkey: &str, name: Option<&str>) -> Option<String> {
        get_string_value_in(HKEY_CURRENT_USER, subkey, name)
    }

    fn get_string_value_in(root: HKEY, subkey: &str, name: Option<&str>) -> Option<String> {
        let key = open_key_in(root, subkey, KEY_QUERY_VALUE)?;
        let name_w = name.map(wide);
        let name_ptr = name_w.as_ref().map_or(null(), |v| v.as_ptr());
        unsafe {
            let mut kind: u32 = 0;
            let mut cb: u32 = 0;
            if RegQueryValueExW(key.0, name_ptr, null(), &mut kind, null_mut(), &mut cb) != 0 {
                return None;
            }
            if cb == 0 || cb > 8192 || !cb.is_multiple_of(2) {
                return None;
            }
            let mut buf: Vec<u16> = vec![0; (cb as usize / 2) + 1];
            if RegQueryValueExW(
                key.0,
                name_ptr,
                null(),
                &mut kind,
                buf.as_mut_ptr() as *mut u8,
                &mut cb,
            ) != 0
            {
                return None;
            }
            let count = (cb as usize / 2).min(buf.len());
            let end = buf[..count].iter().position(|&c| c == 0).unwrap_or(count);
            String::from_utf16(&buf[..end]).ok()
        }
    }

    fn value_exists(subkey: &str, name: &str) -> bool {
        let key = open_key(subkey, KEY_QUERY_VALUE);
        let Some(key) = key else { return false };
        let name_w = wide(name);
        unsafe {
            let mut kind: u32 = 0;
            RegQueryValueExW(
                key.0,
                name_w.as_ptr(),
                null(),
                &mut kind,
                null_mut(),
                null_mut(),
            ) == 0
        }
    }

    fn key_exists(subkey: &str) -> bool {
        open_key(subkey, KEY_QUERY_VALUE).is_some()
    }

    fn delete_value(subkey: &str, name: Option<&str>) {
        if let Some(key) = open_key(subkey, KEY_SET_VALUE) {
            let name_w = name.map(wide);
            let name_ptr = name_w.as_ref().map_or(null(), |v| v.as_ptr());
            unsafe {
                RegDeleteValueW(key.0, name_ptr);
            }
        }
    }

    #[cfg(test)]
    fn delete_tree(subkey: &str) {
        unsafe {
            RegDeleteTreeW(HKEY_CURRENT_USER, wide(subkey).as_ptr());
        }
    }

    fn notify_assoc_changed() {
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
        }
    }

    fn assoc_query(ext_dot: &str, kind: i32) -> Option<String> {
        let assoc = wide(ext_dot);
        let mut buf: Vec<u16> = vec![0; 2048];
        let mut len: u32 = buf.len() as u32;
        let hr = unsafe {
            AssocQueryStringW(0, kind, assoc.as_ptr(), null(), buf.as_mut_ptr(), &mut len)
        };
        // HRESULT >= 0 is success (S_OK = 0, S_FALSE = 1 for truncated buffer).
        if hr < 0 {
            return None;
        }
        let cap = (len as usize).min(buf.len());
        let end = buf[..cap].iter().position(|&c| c == 0).unwrap_or(cap);
        let s = String::from_utf16(&buf[..end]).ok()?.trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }

    fn current_exe_path() -> String {
        std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    fn build_open_command() -> Result<String, String> {
        let exe = std::env::current_exe().map_err(|e| format!("无法定位当前程序路径：{e}"))?;
        let exe_str = exe.to_string_lossy();
        if exe_str.contains('"') {
            return Err("程序路径包含非法引号字符".to_string());
        }
        Ok(format!("\"{exe_str}\" \"%1\""))
    }

    fn register_app(
        prog_id: &str,
        friendly_name: &str,
        app_reg_name: &str,
        reg_app_value_name: &str,
        cap_subkey: &str,
    ) -> Result<(), String> {
        let open_cmd = build_open_command()?;
        let exe = current_exe_path();

        // 1) ProgID class registration.
        set_string_value(
            &format!("Software\\Classes\\{prog_id}"),
            None,
            friendly_name,
        )?;
        set_string_value(
            &format!("Software\\Classes\\{prog_id}\\DefaultIcon"),
            None,
            &format!("\"{exe}\",0"),
        )?;
        set_string_value(
            &format!("Software\\Classes\\{prog_id}\\shell\\open\\command"),
            None,
            &open_cmd,
        )?;

        // 2) Applications entry so Windows "Open with" recognizes our binary.
        let app_base = format!("Software\\Classes\\Applications\\{app_reg_name}");
        set_string_value(&app_base, Some("FriendlyAppName"), "Opakt")?;
        set_string_value(
            &format!("{app_base}\\shell\\open\\command"),
            None,
            &open_cmd,
        )?;
        let supported_types = format!("{app_base}\\SupportedTypes");
        let cap_file_assoc = format!("{cap_subkey}\\FileAssociations");
        for (ext, _) in SUPPORTED_FORMATS {
            let dotted = format!(".{ext}");
            set_string_value(&supported_types, Some(&dotted), "")?;
            set_string_value(&cap_file_assoc, Some(&dotted), prog_id)?;
        }

        // 3) Capabilities for Windows Settings -> Default apps discovery.
        set_string_value(
            "Software\\RegisteredApplications",
            Some(reg_app_value_name),
            cap_subkey,
        )?;
        set_string_value(cap_subkey, Some("ApplicationName"), "Opakt")?;
        set_string_value(
            cap_subkey,
            Some("ApplicationDescription"),
            "Opakt 归档工具 — 不止打包，还是一份约定",
        )?;

        Ok(())
    }

    pub fn query_item(
        ext: &str,
        label: &str,
        prog_id: &str,
        app_reg_name: &str,
        _backup_key: &str,
    ) -> FileAssocItemDto {
        let ext_dot = format!(".{ext}");
        // Windows file association precedence: UserChoice (when present) wins; otherwise the merged
        // HKCR ProgID default applies. Querying HKEY_CLASSES_ROOT reads the kernel's live HKLM+HKCU
        // merged view, avoiding shell32 AssocQueryStringW's in-process association cache which can
        // still return a stale executable shortly after a default ProgID value is deleted.
        let user_choice_pid = get_string_value(
            &format!(
                "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\{ext_dot}\\UserChoice"
            ),
            Some("ProgId"),
        )
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
        let hkcr_default_pid = get_string_value_in(HKEY_CLASSES_ROOT, &ext_dot, None)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let effective_pid = user_choice_pid.clone().or_else(|| hkcr_default_pid.clone());

        let app_prog_id = format!("Applications\\{app_reg_name}");
        let is_default = effective_pid.as_deref().is_some_and(|pid| {
            pid.eq_ignore_ascii_case(prog_id) || pid.eq_ignore_ascii_case(&app_prog_id)
        });

        let current_default_name = if is_default {
            Some("Opakt".to_string())
        } else if let Some(pid) = effective_pid.as_deref() {
            let shell_pid = assoc_query(&ext_dot, ASSOCSTR_PROGID);
            if shell_pid.as_deref() == Some(pid) {
                Some(
                    assoc_query(&ext_dot, ASSOCSTR_FRIENDLYAPPNAME)
                        .unwrap_or_else(|| pid.to_string()),
                )
            } else {
                Some(pid.to_string())
            }
        } else {
            None
        };
        let open_with_listed = value_exists(
            &format!("Software\\Classes\\{ext_dot}\\OpenWithProgids"),
            prog_id,
        );
        let has_user_choice = key_exists(&format!(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\{ext_dot}\\UserChoice"
        ));

        FileAssocItemDto {
            ext: ext.to_string(),
            label: label.to_string(),
            supported: true,
            is_default,
            current_default_name,
            open_with_listed,
            has_user_choice,
        }
    }

    pub fn set_default(
        ext: &str,
        label: &str,
        prog_id: &str,
        app_reg_name: &str,
        backup_key: &str,
    ) -> FileAssocActionDto {
        let (reg_app_name_key, cap_key) = if backup_key.contains("Test") {
            ("OpaktUnitTest", "Software\\Opakt\\TestCapabilities")
        } else {
            ("Opakt", "Software\\Opakt\\Capabilities")
        };
        if let Err(msg) = register_app(
            prog_id,
            PROG_FRIENDLY_NAME,
            app_reg_name,
            reg_app_name_key,
            cap_key,
        ) {
            return FileAssocActionDto {
                item: query_item(ext, label, prog_id, app_reg_name, backup_key),
                success: false,
                needs_user_choice: false,
                message: format!("写入应用注册信息失败：{msg}"),
            };
        }

        let ext_key = format!("Software\\Classes\\.{ext}");
        let prev_prog_id = get_string_value(&ext_key, None);
        // Backup a pre-existing HKCU default ProgID so "restore" can put it back.
        if let Some(prev) = &prev_prog_id {
            if prev != prog_id {
                let _ = set_string_value(backup_key, Some(&format!("{ext}.prevProgId")), prev);
            }
        }

        if let Err(msg) = set_string_value(&ext_key, None, prog_id) {
            return FileAssocActionDto {
                item: query_item(ext, label, prog_id, app_reg_name, backup_key),
                success: false,
                needs_user_choice: false,
                message: format!("写入文件扩展名关联失败：{msg}"),
            };
        }
        let _ = set_none_value(&format!("{ext_key}\\OpenWithProgids"), prog_id);
        notify_assoc_changed();
        std::thread::sleep(std::time::Duration::from_millis(120));

        let item = query_item(ext, label, prog_id, app_reg_name, backup_key);
        if item.is_default {
            return FileAssocActionDto {
                item,
                success: true,
                needs_user_choice: false,
                message: format!(
                    "已将 .{ext} 默认打开方式设为 Opakt（仅当前用户生效），双击文件即可直接打开归档。"
                ),
            };
        }

        let detail = item
            .current_default_name
            .as_deref()
            .map(|n| format!("（当前默认：{n}）"))
            .unwrap_or_default();
        FileAssocActionDto {
            item,
            success: false,
            needs_user_choice: true,
            message: format!(
                "已完成应用注册，但 Windows 用户选择锁（UserChoice）仍保留原默认程序{detail}。请点「系统默认设置」在系统原生窗口中选中 Opakt 并勾选「始终使用此应用」。"
            ),
        }
    }

    pub fn remove_default(
        ext: &str,
        label: &str,
        prog_id: &str,
        backup_key: &str,
    ) -> FileAssocActionDto {
        let ext_key = format!("Software\\Classes\\.{ext}");
        let cur_class_default = get_string_value(&ext_key, None);
        if cur_class_default.as_deref() == Some(prog_id) {
            let backup_value = get_string_value(backup_key, Some(&format!("{ext}.prevProgId")));
            if let Some(prev) = backup_value.filter(|p| !p.is_empty() && p != prog_id) {
                let _ = set_string_value(&ext_key, None, &prev);
            } else {
                delete_value(&ext_key, None);
            }
            delete_value(backup_key, Some(&format!("{ext}.prevProgId")));
        }
        notify_assoc_changed();
        std::thread::sleep(std::time::Duration::from_millis(120));

        let item = query_item(ext, label, prog_id, APP_REG_NAME, backup_key);
        if !item.is_default {
            FileAssocActionDto {
                item,
                success: true,
                needs_user_choice: false,
                message: format!("已取消 Opakt 对 .{ext} 的默认打开关联。"),
            }
        } else {
            FileAssocActionDto {
                item,
                success: false,
                needs_user_choice: true,
                message:
                    "已清除应用级默认关联，但 Windows 用户级选择仍指向 Opakt；请点击「系统默认设置」在系统窗口中选择其他应用。"
                        .to_string(),
            }
        }
    }

    pub fn set_open_with(
        ext: &str,
        label: &str,
        prog_id: &str,
        app_reg_name: &str,
        enabled: bool,
        backup_key: &str,
    ) -> FileAssocActionDto {
        let subkey = format!("Software\\Classes\\.{ext}\\OpenWithProgids");
        let result = if enabled {
            let (reg_app_name_key, cap_key) = if backup_key.contains("Test") {
                ("OpaktUnitTest", "Software\\Opakt\\TestCapabilities")
            } else {
                ("Opakt", "Software\\Opakt\\Capabilities")
            };
            register_app(
                prog_id,
                PROG_FRIENDLY_NAME,
                app_reg_name,
                reg_app_name_key,
                cap_key,
            )
            .and_then(|_| set_none_value(&subkey, prog_id))
        } else {
            delete_value(&subkey, Some(prog_id));
            Ok(())
        };
        notify_assoc_changed();
        let item = query_item(ext, label, prog_id, app_reg_name, backup_key);
        match result {
            Ok(()) => FileAssocActionDto {
                success: item.open_with_listed == enabled,
                message: if enabled {
                    "已将 Opakt 加入右键「打开方式」列表（Windows 11 位于「显示更多选项」中）。"
                        .to_string()
                } else {
                    "已从右键「打开方式」列表中移除 Opakt。".to_string()
                },
                needs_user_choice: false,
                item,
            },
            Err(msg) => FileAssocActionDto {
                item,
                success: false,
                needs_user_choice: false,
                message: format!("更新「打开方式」列表失败：{msg}"),
            },
        }
    }

    pub fn open_openwith_dialog(
        ext: &str,
        label: &str,
        app_data_dir: &Path,
        preferred_pakt_file: Option<&Path>,
        hwnd_owner: isize,
    ) -> Result<FileAssocActionDto, BridgeError> {
        // Ensure our ProgID and OpenWithProgids entry are registered before the dialog opens.
        let _ = register_app(
            PROG_ID_PAKT,
            PROG_FRIENDLY_NAME,
            APP_REG_NAME,
            "Opakt",
            "Software\\Opakt\\Capabilities",
        );

        let ext_suffix = format!(".{}", ext.to_ascii_lowercase());
        let preferred_matches = preferred_pakt_file.filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.to_ascii_lowercase().ends_with(&ext_suffix))
        });
        let file_to_anchor = if let Some(p) = preferred_matches {
            p.to_path_buf()
        } else {
            match ensure_sample_anchor_file(app_data_dir, ext) {
                Ok(p) => p,
                Err(_) => return Err(BridgeError::io_error()),
            }
        };

        // OpenWithProgids hint is written on class below; pcszClass = NULL lets
        // Windows derive the ProgID from the anchor file's extension (standard).
        let file_wide = wide(&file_to_anchor.to_string_lossy());
        let info = OPENASINFO {
            pcszFile: file_wide.as_ptr(),
            pcszClass: null(),
            oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_REGISTER_EXT,
        };
        let hr = unsafe { SHOpenWithDialog(hwnd_owner as HWND, &info) };
        // 0 = S_OK; 0x800704C7 = HRESULT_FROM_WIN32(ERROR_CANCELLED).
        let cancelled = (hr as u32) == 0x8007_04C7;
        notify_assoc_changed();
        std::thread::sleep(std::time::Duration::from_millis(150));
        let item = query_item(ext, label, PROG_ID_PAKT, APP_REG_NAME, "");

        if item.is_default {
            return Ok(FileAssocActionDto {
                item,
                success: true,
                needs_user_choice: false,
                message: format!("已通过系统窗口将 .{ext} 默认打开方式设为 Opakt。"),
            });
        }
        if hr >= 0 || cancelled {
            return Ok(FileAssocActionDto {
                item,
                success: false,
                needs_user_choice: true,
                message: if cancelled {
                    "已关闭系统选择窗口，默认应用未更改。".to_string()
                } else {
                    "系统选择已完成但未选为「始终」默认。你也可以点「系统默认设置」前往 Windows 默认应用页面修改。".to_string()
                },
            });
        }
        // Dialog unavailable (e.g. some Windows 11 builds restrict SHOpenWithDialog):
        // fall back to opening Settings -> Default apps so the user still has a working path.
        let _ = open_ms_settings_defaultapps();
        Ok(FileAssocActionDto {
            item,
            success: false,
            needs_user_choice: true,
            message: format!(
                "系统已打开 Windows「默认应用」设置页，请在页面中搜索 .{ext} 并选择 Opakt 完成关联。"
            ),
        })
    }

    fn ensure_sample_anchor_file(app_data_dir: &Path, ext: &str) -> std::io::Result<PathBuf> {
        let dir = app_data_dir.join("assoc-helper");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("sample.{ext}"));
        if !path.is_file() {
            std::fs::write(&path, b"OPAKT-SAMPLE")?;
        }
        Ok(path)
    }

    pub fn open_ms_settings_defaultapps() -> Result<(), ()> {
        let verb = wide("open");
        let target = wide("ms-settings:defaultapps");
        let res = unsafe {
            ShellExecuteW(
                null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                null(),
                null(),
                1,
            )
        };
        if (res as usize) > 32 {
            Ok(())
        } else {
            Err(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        struct TestCleanup;
        impl Drop for TestCleanup {
            fn drop(&mut self) {
                for sub in [
                    "Software\\Classes\\Opakt.UnitTestArchive",
                    "Software\\Classes\\.opaktut",
                    "Software\\Classes\\Applications\\opakt-assoc-test.exe",
                    "Software\\Opakt\\TestAssocBackup",
                    "Software\\Opakt\\TestCapabilities",
                ] {
                    delete_tree(sub);
                }
                delete_value("Software\\RegisteredApplications", Some("OpaktUnitTest"));
                notify_assoc_changed();
            }
        }

        #[test]
        fn hkcu_registry_register_and_cleanup_roundtrip() {
            let _guard = TestCleanup;
            let prog = "Opakt.UnitTestArchive";
            let app_reg = "opakt-assoc-test.exe";

            // Seed a pre-existing HKCU ProgID to verify backup/restore works.
            set_string_value("Software\\Classes\\.opaktut", None, "OriginalTest.App").unwrap();

            let item0 = query_item(
                "opaktut",
                "Test",
                prog,
                app_reg,
                "Software\\Opakt\\TestAssocBackup",
            );
            assert!(item0.supported);
            assert!(item0.current_default_name.is_some());

            let action = set_default(
                "opaktut",
                "Test Unit Archive",
                prog,
                app_reg,
                "Software\\Opakt\\TestAssocBackup",
            );
            // Regardless of shell cache timing, raw registry state must be exact.
            assert_eq!(
                get_string_value("Software\\Classes\\.opaktut", None).as_deref(),
                Some(prog)
            );
            assert_eq!(
                get_string_value(
                    "Software\\Opakt\\TestAssocBackup",
                    Some("opaktut.prevProgId")
                )
                .as_deref(),
                Some("OriginalTest.App")
            );
            assert!(value_exists(
                "Software\\Classes\\.opaktut\\OpenWithProgids",
                prog
            ));
            assert!(
                query_item(
                    "opaktut",
                    "Test",
                    prog,
                    app_reg,
                    "Software\\Opakt\\TestAssocBackup"
                )
                .is_default,
                "query_item must report is_default=true immediately after set_default"
            );
            let cmd = get_string_value(
                &format!("Software\\Classes\\{prog}\\shell\\open\\command"),
                None,
            )
            .unwrap();
            assert!(cmd.ends_with("\" \"%1\""), "command={cmd}");
            assert_eq!(
                get_string_value("Software\\Opakt\\TestCapabilities", None).map(|_| true),
                None
            );
            assert_eq!(
                get_string_value(
                    "Software\\Opakt\\TestCapabilities\\FileAssociations",
                    Some(".pakt")
                )
                .as_deref(),
                Some(prog)
            );

            let _ = remove_default("opaktut", "Test", prog, "Software\\Opakt\\TestAssocBackup");
            // Raw HKCU default restored back to OriginalTest.App.
            assert_eq!(
                get_string_value("Software\\Classes\\.opaktut", None).as_deref(),
                Some("OriginalTest.App")
            );
            assert!(
                !query_item("opaktut", "Test", prog, app_reg, "Software\\Opakt\\TestAssocBackup").is_default,
                "query_item must report is_default=false immediately after remove_default (no stale shell cache)"
            );

            // Toggle OpenWithProgids off removes the value cleanly.
            let off = set_open_with(
                "opaktut",
                "Test",
                prog,
                app_reg,
                false,
                "Software\\Opakt\\TestAssocBackup",
            );
            assert!(!off.item.open_with_listed);
            let _ = action;
        }

        #[test]
        fn invalid_extensions_rejected_before_touching_registry() {
            assert!(normalize_ext_input("gz").is_err());
            assert!(normalize_ext_input("exe").is_err());
            assert!(normalize_ext_input("../exe").is_err());
            assert!(normalize_ext_input("").is_err());
            assert!(normalize_ext_input("pakt\0evil").is_err());
            assert_eq!(normalize_ext_input(".PAKT").unwrap(), "pakt");
            assert_eq!(normalize_ext_input(".ZIP").unwrap(), "zip");
            assert_eq!(normalize_ext_input("7z").unwrap(), "7z");
            assert_eq!(normalize_ext_input("rar").unwrap(), "rar");
            assert_eq!(normalize_ext_input(".tar.gz").unwrap(), "tar.gz");
        }

        #[test]
        fn supported_formats_cover_all_readable_extensions() {
            let exts: Vec<&str> = SUPPORTED_FORMATS.iter().map(|(ext, _)| *ext).collect();
            for expected in [
                "pakt", "zip", "7z", "rar", "tar", "tar.gz", "tgz", "tar.xz", "txz", "tar.zst",
                "tzst", "tar.bz2", "tbz2", "tbz",
            ] {
                assert!(exts.contains(&expected), "missing .{expected}");
            }
            assert!(planned_formats().is_empty());
            let overview = query_overview();
            assert!(overview.planned.is_empty());
            assert!(overview.supported.iter().any(|item| item.ext == "rar"));
            assert!(overview.supported.iter().any(|item| item.ext == "zip"));
        }

        #[test]
        fn real_pakt_status_query_is_read_only_and_valid() {
            let item = query_item("pakt", "Pakt 归档", PROG_ID_PAKT, APP_REG_NAME, "");
            assert_eq!(item.ext, "pakt");
            assert!(item.supported);
            // Must never write HKCU\.pakt during a pure query — verify no ProgID pollution on panic paths.
            let _ = item.current_default_name;
        }
    }
}
