#![allow(non_upper_case_globals)]

use crate::{PermissionStatus, UiNode};
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr;
use std::sync::Mutex;

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFBooleanRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFIndex = isize;
type CFStringEncoding = u32;
type AXUIElementRef = *const c_void;
type AXError = i32;

const kCFStringEncodingUTF8: CFStringEncoding = 0x0800_0100;
const kAXErrorSuccess: AXError = 0;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: CFBooleanRef;
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFDictionaryCreate(
        allocator: CFAllocatorRef,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: CFIndex,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const c_char,
        encoding: CFStringEncoding,
    ) -> CFStringRef;
    fn CFStringGetLength(the_string: CFStringRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(
        length: CFIndex,
        encoding: CFStringEncoding,
    ) -> CFIndex;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: CFIndex,
        encoding: CFStringEncoding,
    ) -> u8;
    fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> *const c_void;
    fn CFBooleanGetValue(boolean: CFBooleanRef) -> u8;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementCopyActionNames(
        element: AXUIElementRef,
        names: *mut CFArrayRef,
    ) -> AXError;
    fn AXUIElementPerformAction(
        element: AXUIElementRef,
        action: CFStringRef,
    ) -> AXError;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> AXError;
}

/// RAII 封装的 AXUIElementRef，自动管理 CFRetain / CFRelease
struct AxElement(AXUIElementRef);

// AXUIElementRef 在 macOS 上由 CoreFoundation 引用计数管理，可在互斥锁保护下跨线程传递
unsafe impl Send for AxElement {}

impl AxElement {
    fn from_owned(ptr: AXUIElementRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    fn retain_from_borrowed(ptr: AXUIElementRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            unsafe {
                CFRetain(ptr);
            }
            Some(Self(ptr))
        }
    }
}

impl Drop for AxElement {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CFRelease(self.0);
            }
        }
    }
}

struct CfOwned(CFTypeRef);

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CFRelease(self.0);
            }
        }
    }
}

fn cf_str(s: &str) -> Result<CfOwned> {
    let cstr = CString::new(s)?;
    let ptr = unsafe { CFStringCreateWithCString(ptr::null(), cstr.as_ptr(), kCFStringEncodingUTF8) };
    if ptr.is_null() {
        return Err(anyhow!("创建 CFString 失败: {}", s));
    }
    Ok(CfOwned(ptr))
}

fn cf_to_string(cf: CFTypeRef) -> Option<String> {
    if cf.is_null() {
        return None;
    }
    unsafe {
        if CFGetTypeID(cf) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(cf);
        let max_size = CFStringGetMaximumSizeForEncoding(len, kCFStringEncodingUTF8) + 1;
        if max_size <= 0 {
            return None;
        }
        let mut buf = vec![0u8; max_size as usize];
        let ok = CFStringGetCString(
            cf,
            buf.as_mut_ptr() as *mut c_char,
            max_size,
            kCFStringEncodingUTF8,
        );
        if ok == 0 {
            return None;
        }
        let cstr = CStr::from_ptr(buf.as_ptr() as *const c_char);
        Some(cstr.to_string_lossy().into_owned())
    }
}

fn copy_attr(elem: AXUIElementRef, attr_name: &str) -> Option<CfOwned> {
    let attr = cf_str(attr_name).ok()?;
    let mut out: CFTypeRef = ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(elem, attr.0, &mut out) };
    if err == kAXErrorSuccess && !out.is_null() {
        Some(CfOwned(out))
    } else {
        None
    }
}

fn get_string_attr(elem: AXUIElementRef, attr_name: &str) -> Option<String> {
    let val = copy_attr(elem, attr_name)?;
    let s = cf_to_string(val.0)?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_chars(trimmed, 120))
    }
}

fn get_bool_attr(elem: AXUIElementRef, attr_name: &str, default_val: bool) -> bool {
    let Some(val) = copy_attr(elem, attr_name) else {
        return default_val;
    };
    unsafe {
        if CFGetTypeID(val.0) == CFBooleanGetTypeID() {
            CFBooleanGetValue(val.0) != 0
        } else {
            default_val
        }
    }
}

fn get_action_names(elem: AXUIElementRef) -> Vec<String> {
    let mut arr: CFArrayRef = ptr::null();
    let err = unsafe { AXUIElementCopyActionNames(elem, &mut arr) };
    if err != kAXErrorSuccess || arr.is_null() {
        return Vec::new();
    }
    let owned = CfOwned(arr);
    let mut actions = Vec::new();
    unsafe {
        if CFGetTypeID(owned.0) == CFArrayGetTypeID() {
            let count = CFArrayGetCount(owned.0);
            for i in 0..count {
                let item = CFArrayGetValueAtIndex(owned.0, i);
                if let Some(name) = cf_to_string(item) {
                    actions.push(name);
                }
            }
        }
    }
    actions
}

fn get_children(elem: AXUIElementRef, attr_name: &str) -> Vec<AxElement> {
    let Some(arr) = copy_attr(elem, attr_name) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    unsafe {
        if CFGetTypeID(arr.0) == CFArrayGetTypeID() {
            let count = CFArrayGetCount(arr.0);
            for i in 0..count {
                let item = CFArrayGetValueAtIndex(arr.0, i);
                if let Some(child) = AxElement::retain_from_borrowed(item) {
                    result.push(child);
                }
            }
        }
    }
    result
}

fn is_interesting_role(role: &str) -> bool {
    matches!(
        role,
        "AXButton"
            | "AXTextField"
            | "AXTextArea"
            | "AXSearchField"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXPopUpButton"
            | "AXMenuButton"
            | "AXMenuItem"
            | "AXTab"
            | "AXLink"
            | "AXRow"
            | "AXCell"
            | "AXStaticText"
            | "AXWindow"
            | "AXSheet"
            | "AXDialog"
    )
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}

pub struct AxSession {
    refs: Mutex<HashMap<String, AxElement>>,
}

impl AxSession {
    pub fn new() -> Self {
        Self {
            refs: Mutex::new(HashMap::new()),
        }
    }

    pub fn check_permissions(&self) -> PermissionStatus {
        let trusted = unsafe { AXIsProcessTrusted() != 0 };
        PermissionStatus {
            accessibility_granted: trusted,
        }
    }

    /// 触发 macOS 原生辅助功能授权弹窗，自动把系统认定的宿主进程加入“辅助功能”列表
    pub fn prompt_accessibility_permission(&self) -> bool {
        unsafe {
            let keys = [kAXTrustedCheckOptionPrompt as *const c_void];
            let values = [kCFBooleanTrue as *const c_void];
            let dict = CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                ptr::null(),
                ptr::null(),
            );
            let trusted = AXIsProcessTrustedWithOptions(dict) != 0;
            if !dict.is_null() {
                CFRelease(dict);
            }
            trusted
        }
    }

    pub fn snapshot_pid(
        &self,
        pid: i32,
        max_depth: usize,
        max_nodes: usize,
        filter: Option<&str>,
    ) -> Result<Vec<UiNode>> {
        if !self.check_permissions().accessibility_granted {
            return Err(anyhow!(
                "尚未授予 macOS 辅助功能（Accessibility）权限，请在“系统设置 -> 隐私与安全性 -> 辅助功能”中允许当前应用"
            ));
        }

        let app_elem = AxElement::from_owned(unsafe { AXUIElementCreateApplication(pid) })
            .ok_or_else(|| anyhow!("无法为 PID {} 创建 AXUIElement", pid))?;

        // 开启 Electron / Chromium 应用（如 VS Code、Chrome）的内部无障碍树暴露
        unsafe {
            if let Ok(attr) = cf_str("AXManualAccessibility") {
                let _ = AXUIElementSetAttributeValue(app_elem.0, attr.0, kCFBooleanTrue);
            }
            if let Ok(attr) = cf_str("AXEnhancedUserInterface") {
                let _ = AXUIElementSetAttributeValue(app_elem.0, attr.0, kCFBooleanTrue);
            }
        }

        let filter_lower = filter
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());
        // 带关键词过滤时允许更深遍历与更大访问上限，确保能触达 Electron 底部状态栏
        let effective_depth = if filter_lower.is_some() {
            max_depth.max(22)
        } else {
            max_depth
        };
        let max_visited = if filter_lower.is_some() { 5000 } else { 1500 };

        let mut nodes = Vec::new();
        let mut new_refs = HashMap::new();
        let mut counter = 0usize;
        let mut visited = 0usize;

        let windows = get_children(app_elem.0, "AXWindows");
        if windows.is_empty() {
            self.walk(
                &app_elem,
                0,
                effective_depth,
                max_nodes,
                max_visited,
                filter_lower.as_deref(),
                &mut visited,
                &mut counter,
                &mut nodes,
                &mut new_refs,
            );
        } else {
            for win in &windows {
                self.walk(
                    win,
                    0,
                    effective_depth,
                    max_nodes,
                    max_visited,
                    filter_lower.as_deref(),
                    &mut visited,
                    &mut counter,
                    &mut nodes,
                    &mut new_refs,
                );
                if nodes.len() >= max_nodes || visited >= max_visited {
                    break;
                }
            }
        }

        let mut guard = self.refs.lock().map_err(|_| anyhow!("AX 锁异常"))?;
        *guard = new_refs;

        Ok(nodes)
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &self,
        elem: &AxElement,
        depth: usize,
        max_depth: usize,
        max_nodes: usize,
        max_visited: usize,
        filter_lower: Option<&str>,
        visited: &mut usize,
        counter: &mut usize,
        nodes: &mut Vec<UiNode>,
        refs: &mut HashMap<String, AxElement>,
    ) {
        if depth > max_depth || nodes.len() >= max_nodes || *visited >= max_visited {
            return;
        }
        *visited += 1;

        let role = get_string_attr(elem.0, "AXRole").unwrap_or_else(|| "AXUnknown".to_string());
        let title = get_string_attr(elem.0, "AXTitle");
        let description = get_string_attr(elem.0, "AXDescription");
        let value = get_string_attr(elem.0, "AXValue");
        let enabled = get_bool_attr(elem.0, "AXEnabled", true);

        let should_collect = if let Some(q) = filter_lower {
            let matches = |opt: &Option<String>| {
                opt.as_deref()
                    .is_some_and(|s| s.to_lowercase().contains(q))
            };
            matches(&title) || matches(&description) || matches(&value) || role.to_lowercase().contains(q)
        } else {
            let has_label = title.is_some() || description.is_some() || value.is_some();
            if is_interesting_role(&role) && has_label {
                true
            } else {
                let actions = get_action_names(elem.0);
                actions.iter().any(|a| a == "AXPress" || a == "AXConfirm")
            }
        };

        if should_collect {
            let actions = get_action_names(elem.0);
            *counter += 1;
            let ref_id = format!("e{}", *counter);
            if let Some(retained) = AxElement::retain_from_borrowed(elem.0) {
                refs.insert(ref_id.clone(), retained);
                nodes.push(UiNode {
                    ref_id,
                    role,
                    title,
                    description,
                    value,
                    enabled,
                    actions,
                });
            }
        }

        if depth < max_depth && nodes.len() < max_nodes && *visited < max_visited {
            let children = get_children(elem.0, "AXChildren");
            for child in &children {
                self.walk(
                    child,
                    depth + 1,
                    max_depth,
                    max_nodes,
                    max_visited,
                    filter_lower,
                    visited,
                    counter,
                    nodes,
                    refs,
                );
                if nodes.len() >= max_nodes || *visited >= max_visited {
                    break;
                }
            }
        }
    }

    pub fn press(&self, node_ref: &str) -> Result<()> {
        let guard = self.refs.lock().map_err(|_| anyhow!("AX 锁异常"))?;
        let elem = guard.get(node_ref).ok_or_else(|| {
            anyhow!(
                "STALE_REF: 找不到控件引用 {}，请先重新调用 ax_snapshot 获取最新控件树",
                node_ref
            )
        })?;

        let press_action = cf_str("AXPress")?;
        let confirm_action = cf_str("AXConfirm")?;

        // 先尝试直接点击当前节点；若为文本叶子节点（如 Electron 菜单项里的 AXStaticText），向上最多回溯 3 层 AXParent 尝试点击
        let mut current = AxElement::retain_from_borrowed(elem.0);
        let mut last_err = -1;
        for _ in 0..4 {
            let Some(ref cur) = current else {
                break;
            };
            let err = unsafe { AXUIElementPerformAction(cur.0, press_action.0) };
            if err == kAXErrorSuccess {
                return Ok(());
            }
            let err2 = unsafe { AXUIElementPerformAction(cur.0, confirm_action.0) };
            if err2 == kAXErrorSuccess {
                return Ok(());
            }
            last_err = err;

            current = copy_attr(cur.0, "AXParent")
                .and_then(|parent_cf| AxElement::retain_from_borrowed(parent_cf.0));
        }

        Err(anyhow!(
            "对控件 {}（含父级回溯）执行 AXPress/AXConfirm 失败 (AXError={})",
            node_ref,
            last_err
        ))
    }

    pub fn set_value(&self, node_ref: &str, value: &str) -> Result<()> {
        let guard = self.refs.lock().map_err(|_| anyhow!("AX 锁异常"))?;
        let elem = guard.get(node_ref).ok_or_else(|| {
            anyhow!(
                "STALE_REF: 找不到控件引用 {}，请先重新调用 ax_snapshot 获取最新控件树",
                node_ref
            )
        })?;

        let attr = cf_str("AXValue")?;
        let val = cf_str(value)?;
        let err = unsafe { AXUIElementSetAttributeValue(elem.0, attr.0, val.0) };
        if err == kAXErrorSuccess {
            Ok(())
        } else {
            Err(anyhow!(
                "向控件 {} 写入 AXValue 失败 (AXError={})",
                node_ref,
                err
            ))
        }
    }
}
