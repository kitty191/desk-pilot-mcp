#![cfg(target_os = "macos")]

use std::ffi::{CStr, c_char, c_void};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use crate::coords::{DisplayInfo, Point, Rect};
use crate::platform::{
    AppIdentity, CapturedImage, MouseButton, PermissionStatus, PlatformBackend, PlatformError,
    ScreenshotTarget, WindowInfo,
};
use crate::safety::{ModifierKey, NormalizedHotkey};
use crate::ui_tree::{RawUiNode, UiTreeSnapshot, prune_ui_tree};

// ---------------------------------------------------------------------------
// Minimal, RAII-managed macOS CoreFoundation / CoreGraphics / Accessibility FFI
// ---------------------------------------------------------------------------

type CFIndex = isize;
type CFTypeID = usize;
type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFNumberRef = *const c_void;
type CFBooleanRef = *const c_void;
type AXUIElementRef = *const c_void;
type AXValueRef = *const c_void;
type CGDirectDisplayID = u32;
type CGDisplayModeRef = *const c_void;
type CGEventRef = *mut c_void;
type CGEventSourceRef = *const c_void;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT32_TYPE: CFIndex = 3;
const K_CF_NUMBER_SINT64_TYPE: CFIndex = 4;
const K_CF_NUMBER_FLOAT64_TYPE: CFIndex = 6;

const K_CG_WINDOW_LIST_OPTION_ALL: u32 = 0;
const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
const K_CG_NULL_WINDOW_ID: u32 = 0;

const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_EVENT_SOURCE_STATE_HID_SYSTEM: i32 = 1;
const K_CG_SCROLL_EVENT_UNIT_PIXEL: u32 = 0;

const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;

const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;

const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;

const K_AX_ERROR_SUCCESS: i32 = 0;
const K_AX_VALUE_TYPE_CG_POINT: i32 = 1;
const K_AX_VALUE_TYPE_CG_SIZE: i32 = 2;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFStringGetTypeID() -> CFTypeID;
    fn CFArrayGetTypeID() -> CFTypeID;
    fn CFDictionaryGetTypeID() -> CFTypeID;
    fn CFNumberGetTypeID() -> CFTypeID;
    fn CFBooleanGetTypeID() -> CFTypeID;
    fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        num_bytes: CFIndex,
        encoding: u32,
        is_external_representation: u8,
    ) -> CFStringRef;
    fn CFStringGetLength(the_string: CFStringRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: CFIndex,
        encoding: u32,
    ) -> u8;
    fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> CFTypeRef;
    fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
    fn CFBooleanGetValue(boolean: CFBooleanRef) -> u8;
    fn CFNumberGetValue(number: CFNumberRef, the_type: CFIndex, value_ptr: *mut c_void) -> u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGMainDisplayID() -> CGDirectDisplayID;
    fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut CGDirectDisplayID,
        display_count: *mut u32,
    ) -> i32;
    fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
    fn CGDisplayCopyDisplayMode(display: CGDirectDisplayID) -> CGDisplayModeRef;
    fn CGDisplayModeGetWidth(mode: CGDisplayModeRef) -> usize;
    fn CGDisplayModeGetPixelWidth(mode: CGDisplayModeRef) -> usize;
    fn CGDisplayModeRelease(mode: CGDisplayModeRef);
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CFArrayRef;
    fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect) -> bool;
    fn CGEventSourceCreate(state_id: i32) -> CGEventSourceRef;
    fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
    fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> CGEventRef;
    fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    fn CGEventCreateScrollWheelEvent2(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventKeyboardSetUnicodeString(
        event: CGEventRef,
        string_length: usize,
        unicode_string: *const u16,
    );
    fn CGEventPost(tap: u32, event: CGEventRef);
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementGetPid(element: AXUIElementRef, pid: *mut i32) -> i32;
    fn AXValueGetValue(value: AXValueRef, value_type: i32, value_ptr: *mut c_void) -> bool;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, timeout_in_seconds: f32) -> i32;
}

/// RAII wrapper for owned `CFTypeRef` pointers (`Create` / `Copy` rule).
struct CfOwned(CFTypeRef);

impl CfOwned {
    fn new(ptr: CFTypeRef) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }

    fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

/// RAII wrapper for owned `CGEventRef` pointers.
struct CgEventOwned(CGEventRef);

impl CgEventOwned {
    fn new(ptr: CGEventRef) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }

    fn as_ptr(&self) -> CGEventRef {
        self.0
    }
}

impl Drop for CgEventOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0.cast()) };
        }
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

static SHOT_COUNTER: AtomicU64 = AtomicU64::new(1);

fn cf_string(s: &str) -> Option<CfOwned> {
    let ptr = unsafe {
        CFStringCreateWithBytes(
            std::ptr::null(),
            s.as_ptr(),
            s.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
            0,
        )
    };
    CfOwned::new(ptr)
}

unsafe fn cf_string_to_rust(cf: CFTypeRef) -> Option<String> {
    if cf.is_null() {
        return None;
    }
    if unsafe { CFGetTypeID(cf) != CFStringGetTypeID() } {
        return None;
    }
    let len = unsafe { CFStringGetLength(cf) };
    let max_size = unsafe { CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) } + 1;
    if max_size <= 0 {
        return None;
    }
    let mut buf = vec![0u8; max_size as usize];
    let ok = unsafe {
        CFStringGetCString(
            cf,
            buf.as_mut_ptr().cast::<c_char>(),
            max_size,
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    if ok == 0 {
        return None;
    }
    let cstr = unsafe { CStr::from_ptr(buf.as_ptr().cast::<c_char>()) };
    Some(cstr.to_string_lossy().into_owned())
}

unsafe fn cf_number_to_i64(cf: CFTypeRef) -> Option<i64> {
    if cf.is_null() || unsafe { CFGetTypeID(cf) != CFNumberGetTypeID() } {
        return None;
    }
    let mut val: i64 = 0;
    let ok = unsafe { CFNumberGetValue(cf, K_CF_NUMBER_SINT64_TYPE, (&raw mut val).cast()) };
    if ok != 0 {
        Some(val)
    } else {
        let mut val32: i32 = 0;
        let ok32 =
            unsafe { CFNumberGetValue(cf, K_CF_NUMBER_SINT32_TYPE, (&raw mut val32).cast()) };
        if ok32 != 0 {
            Some(i64::from(val32))
        } else {
            None
        }
    }
}

unsafe fn cf_number_to_f64(cf: CFTypeRef) -> Option<f64> {
    if cf.is_null() || unsafe { CFGetTypeID(cf) != CFNumberGetTypeID() } {
        return None;
    }
    let mut val: f64 = 0.0;
    let ok = unsafe { CFNumberGetValue(cf, K_CF_NUMBER_FLOAT64_TYPE, (&raw mut val).cast()) };
    if ok != 0 { Some(val) } else { None }
}

unsafe fn cf_bool_to_rust(cf: CFTypeRef) -> Option<bool> {
    if cf.is_null() || unsafe { CFGetTypeID(cf) != CFBooleanGetTypeID() } {
        return None;
    }
    Some(unsafe { CFBooleanGetValue(cf) != 0 })
}

unsafe fn cf_dict_get(dict: CFDictionaryRef, key: &str) -> CFTypeRef {
    let Some(cf_key) = cf_string(key) else {
        return std::ptr::null();
    };
    unsafe { CFDictionaryGetValue(dict, cf_key.as_ptr()) }
}

unsafe fn ax_copy_attr(element: AXUIElementRef, attr: &str) -> Option<CfOwned> {
    let cf_attr = cf_string(attr)?;
    let mut value: CFTypeRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(element, cf_attr.as_ptr(), &raw mut value) };
    if err == K_AX_ERROR_SUCCESS {
        CfOwned::new(value)
    } else {
        None
    }
}

unsafe fn ax_get_string(element: AXUIElementRef, attr: &str) -> Option<String> {
    let owned = unsafe { ax_copy_attr(element, attr) }?;
    let ptr = owned.as_ptr();
    if let Some(s) = unsafe { cf_string_to_rust(ptr) } {
        return Some(s);
    }
    if let Some(b) = unsafe { cf_bool_to_rust(ptr) } {
        return Some(b.to_string());
    }
    if let Some(n) = unsafe { cf_number_to_f64(ptr) } {
        if (n.fract()).abs() < f64::EPSILON {
            return Some(format!("{}", n as i64));
        }
        return Some(format!("{n:.2}"));
    }
    None
}

unsafe fn ax_get_bool(element: AXUIElementRef, attr: &str) -> Option<bool> {
    let owned = unsafe { ax_copy_attr(element, attr) }?;
    unsafe { cf_bool_to_rust(owned.as_ptr()) }
}

unsafe fn ax_get_bounds(element: AXUIElementRef) -> Rect {
    let mut pos = CGPoint::default();
    let mut size = CGSize::default();

    let has_pos = if let Some(owned) = unsafe { ax_copy_attr(element, "AXPosition") } {
        unsafe {
            AXValueGetValue(
                owned.as_ptr(),
                K_AX_VALUE_TYPE_CG_POINT,
                (&raw mut pos).cast(),
            )
        }
    } else {
        false
    };

    let has_size = if let Some(owned) = unsafe { ax_copy_attr(element, "AXSize") } {
        unsafe {
            AXValueGetValue(
                owned.as_ptr(),
                K_AX_VALUE_TYPE_CG_SIZE,
                (&raw mut size).cast(),
            )
        }
    } else {
        false
    };

    if has_pos && has_size {
        Rect::new(pos.x, pos.y, size.width, size.height)
    } else {
        Rect::new(0.0, 0.0, 0.0, 0.0)
    }
}

unsafe fn walk_ax_element(
    element: AXUIElementRef,
    depth: usize,
    max_depth: usize,
    remaining_budget: &mut usize,
) -> Option<RawUiNode> {
    if depth > max_depth || *remaining_budget == 0 || element.is_null() {
        return None;
    }
    *remaining_budget -= 1;

    let role = unsafe { ax_get_string(element, "AXRole") }.unwrap_or_else(|| "AXUnknown".into());
    let subrole = unsafe { ax_get_string(element, "AXSubrole") };
    let title = unsafe { ax_get_string(element, "AXTitle") }
        .or_else(|| unsafe { ax_get_string(element, "AXPlaceholderValue") });
    let value = unsafe { ax_get_string(element, "AXValue") };
    let description = unsafe { ax_get_string(element, "AXDescription") }
        .or_else(|| unsafe { ax_get_string(element, "AXHelp") });
    let bounds = unsafe { ax_get_bounds(element) };
    let enabled = unsafe { ax_get_bool(element, "AXEnabled") }.unwrap_or(true);
    let hidden = unsafe { ax_get_bool(element, "AXHidden") }.unwrap_or(false);

    let mut children = Vec::new();
    if depth < max_depth && !hidden && *remaining_budget > 0 {
        let children_cf = unsafe { ax_copy_attr(element, "AXVisibleChildren") }
            .filter(|arr| unsafe {
                CFGetTypeID(arr.as_ptr()) == CFArrayGetTypeID() && CFArrayGetCount(arr.as_ptr()) > 0
            })
            .or_else(|| unsafe { ax_copy_attr(element, "AXChildren") });

        if let Some(arr) = children_cf
            && unsafe { CFGetTypeID(arr.as_ptr()) == CFArrayGetTypeID() }
        {
            let count = unsafe { CFArrayGetCount(arr.as_ptr()) };
            let ax_type_id = unsafe { AXUIElementGetTypeID() };
            for idx in 0..count {
                if *remaining_budget == 0 {
                    break;
                }
                let child_ptr = unsafe { CFArrayGetValueAtIndex(arr.as_ptr(), idx) };
                if !child_ptr.is_null()
                    && unsafe { CFGetTypeID(child_ptr) == ax_type_id }
                    && let Some(child_node) = unsafe {
                        walk_ax_element(child_ptr, depth + 1, max_depth, remaining_budget)
                    }
                {
                    children.push(child_node);
                }
            }
        }
    }

    Some(RawUiNode {
        role,
        subrole,
        title,
        value,
        description,
        bounds,
        enabled,
        visible: !hidden,
        children,
    })
}

/// Native macOS backend powered by CoreGraphics, ApplicationServices (AXUIElement),
/// `arboard` + `pbcopy`/`pbpaste` fallback, and built-in `/usr/sbin/screencapture`.
#[derive(Debug, Default)]
pub struct MacOsBackend;

impl MacOsBackend {
    pub fn new() -> Self {
        Self
    }

    fn require_accessibility(&self) -> Result<(), PlatformError> {
        if unsafe { AXIsProcessTrusted() } {
            Ok(())
        } else {
            Err(PlatformError::PermissionDenied(
                "Accessibility permission is not granted. Open System Settings -> Privacy & Security -> Accessibility and grant access to the host app launching desk-pilot-mcp (e.g. Terminal, CC Switch, Antigravity, Codex)."
                    .to_string(),
            ))
        }
    }

    fn require_screen_recording(&self) -> Result<(), PlatformError> {
        if unsafe { CGPreflightScreenCaptureAccess() } {
            Ok(())
        } else {
            Err(PlatformError::PermissionDenied(
                "Screen Recording permission is not granted. Open System Settings -> Privacy & Security -> Screen & System Audio Recording and grant access to the host app launching desk-pilot-mcp."
                    .to_string(),
            ))
        }
    }

    fn query_windows(&self, onscreen_only: bool) -> Result<Vec<WindowInfo>, PlatformError> {
        let options = if onscreen_only {
            K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS
        } else {
            K_CG_WINDOW_LIST_OPTION_ALL | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS
        };
        let arr_ptr = unsafe { CGWindowListCopyWindowInfo(options, K_CG_NULL_WINDOW_ID) };
        let Some(arr) = CfOwned::new(arr_ptr) else {
            return Ok(Vec::new());
        };
        let count = unsafe { CFArrayGetCount(arr.as_ptr()) };
        let frontmost = self.get_frontmost_app().ok().flatten();
        let mut windows = Vec::new();
        let mut marked_frontmost = false;

        for idx in 0..count {
            let dict = unsafe { CFArrayGetValueAtIndex(arr.as_ptr(), idx) };
            if dict.is_null() || unsafe { CFGetTypeID(dict) != CFDictionaryGetTypeID() } {
                continue;
            }
            let layer =
                unsafe { cf_number_to_i64(cf_dict_get(dict, "kCGWindowLayer")) }.unwrap_or(0);
            if layer != 0 {
                continue;
            }
            let Some(app_name) =
                (unsafe { cf_string_to_rust(cf_dict_get(dict, "kCGWindowOwnerName")) })
            else {
                continue;
            };
            if app_name.trim().is_empty() {
                continue;
            }

            let window_id = unsafe { cf_number_to_i64(cf_dict_get(dict, "kCGWindowNumber")) }
                .unwrap_or(0) as u32;
            let pid = unsafe { cf_number_to_i64(cf_dict_get(dict, "kCGWindowOwnerPID")) }
                .unwrap_or(0) as u32;
            let title = unsafe { cf_string_to_rust(cf_dict_get(dict, "kCGWindowName")) }
                .unwrap_or_default();
            let is_onscreen = unsafe { cf_bool_to_rust(cf_dict_get(dict, "kCGWindowIsOnscreen")) }
                .unwrap_or(onscreen_only);

            let mut cg_rect = CGRect::default();
            let bounds_dict = unsafe { cf_dict_get(dict, "kCGWindowBounds") };
            if bounds_dict.is_null()
                || !unsafe { CGRectMakeWithDictionaryRepresentation(bounds_dict, &raw mut cg_rect) }
            {
                continue;
            }
            let bounds = Rect::new(
                cg_rect.origin.x,
                cg_rect.origin.y,
                cg_rect.size.width,
                cg_rect.size.height,
            );
            if bounds.width < 2.0 || bounds.height < 2.0 {
                continue;
            }

            let is_frontmost = if !marked_frontmost {
                let matches = frontmost
                    .as_ref()
                    .map(|f| f.pid == pid)
                    .unwrap_or(windows.is_empty());
                if matches {
                    marked_frontmost = true;
                }
                matches
            } else {
                false
            };

            windows.push(WindowInfo {
                window_id,
                app_name,
                pid,
                title,
                bounds,
                is_minimized: !is_onscreen,
                is_frontmost,
            });
        }

        Ok(windows)
    }

    fn find_running_app(&self, query: &str) -> Result<Option<AppIdentity>, PlatformError> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Ok(None);
        }
        let all_windows = self.query_windows(false)?;
        // Prefer exact case-insensitive match before substring match.
        if let Some(w) = all_windows.iter().find(|w| w.app_name.to_lowercase() == q) {
            return Ok(Some(AppIdentity {
                name: w.app_name.clone(),
                pid: w.pid,
            }));
        }
        if let Some(w) = all_windows
            .iter()
            .find(|w| w.app_name.to_lowercase().contains(&q))
        {
            return Ok(Some(AppIdentity {
                name: w.app_name.clone(),
                pid: w.pid,
            }));
        }
        Ok(None)
    }

    fn event_source(&self) -> Option<CfOwned> {
        let src = unsafe { CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM) };
        CfOwned::new(src)
    }

    fn post_mouse_event(
        &self,
        event_type: u32,
        point: Point,
        button: u32,
        click_state: Option<i64>,
    ) -> Result<(), PlatformError> {
        let src = self.event_source();
        let src_ptr = src.as_ref().map_or(std::ptr::null(), CfOwned::as_ptr);
        let cg_pt = CGPoint {
            x: point.x,
            y: point.y,
        };
        let ev = CgEventOwned::new(unsafe {
            CGEventCreateMouseEvent(src_ptr, event_type, cg_pt, button)
        })
        .ok_or_else(|| PlatformError::OsError("CGEventCreateMouseEvent failed".to_string()))?;

        if let Some(state) = click_state {
            unsafe {
                CGEventSetIntegerValueField(ev.as_ptr(), K_CG_MOUSE_EVENT_CLICK_STATE, state)
            };
        }
        unsafe { CGEventPost(K_CG_HID_EVENT_TAP, ev.as_ptr()) };
        Ok(())
    }

    fn post_keycode(&self, keycode: u16, flags: u64) -> Result<(), PlatformError> {
        let src = self.event_source();
        let src_ptr = src.as_ref().map_or(std::ptr::null(), CfOwned::as_ptr);

        let down = CgEventOwned::new(unsafe { CGEventCreateKeyboardEvent(src_ptr, keycode, true) })
            .ok_or_else(|| {
                PlatformError::OsError("CGEventCreateKeyboardEvent(down) failed".to_string())
            })?;
        let up = CgEventOwned::new(unsafe { CGEventCreateKeyboardEvent(src_ptr, keycode, false) })
            .ok_or_else(|| {
                PlatformError::OsError("CGEventCreateKeyboardEvent(up) failed".to_string())
            })?;

        unsafe {
            CGEventSetFlags(down.as_ptr(), flags);
            CGEventSetFlags(up.as_ptr(), flags);
            CGEventPost(K_CG_HID_EVENT_TAP, down.as_ptr());
        }
        thread::sleep(Duration::from_millis(8));
        unsafe { CGEventPost(K_CG_HID_EVENT_TAP, up.as_ptr()) };
        Ok(())
    }

    fn post_unicode_char(&self, ch: char) -> Result<(), PlatformError> {
        if ch == '\n' || ch == '\r' {
            return self.post_keycode(36, 0);
        }
        if ch == '\t' {
            return self.post_keycode(48, 0);
        }
        let mut utf16 = [0u16; 2];
        let encoded = ch.encode_utf16(&mut utf16);
        let src = self.event_source();
        let src_ptr = src.as_ref().map_or(std::ptr::null(), CfOwned::as_ptr);

        let down = CgEventOwned::new(unsafe { CGEventCreateKeyboardEvent(src_ptr, 0, true) })
            .ok_or_else(|| {
                PlatformError::OsError("CGEventCreateKeyboardEvent(unicode down) failed".into())
            })?;
        let up = CgEventOwned::new(unsafe { CGEventCreateKeyboardEvent(src_ptr, 0, false) })
            .ok_or_else(|| {
                PlatformError::OsError("CGEventCreateKeyboardEvent(unicode up) failed".into())
            })?;

        unsafe {
            CGEventKeyboardSetUnicodeString(down.as_ptr(), encoded.len(), encoded.as_ptr());
            CGEventKeyboardSetUnicodeString(up.as_ptr(), encoded.len(), encoded.as_ptr());
            CGEventPost(K_CG_HID_EVENT_TAP, down.as_ptr());
            CGEventPost(K_CG_HID_EVENT_TAP, up.as_ptr());
        }
        Ok(())
    }
}

impl PlatformBackend for MacOsBackend {
    fn os_name(&self) -> &'static str {
        "macos"
    }

    fn check_permissions(&self) -> PermissionStatus {
        let accessibility_granted = unsafe { AXIsProcessTrusted() };
        let screen_recording_granted = unsafe { CGPreflightScreenCaptureAccess() };
        let mut notes = Vec::new();
        if !accessibility_granted {
            notes.push(
                "Grant Accessibility in System Settings -> Privacy & Security -> Accessibility (add the host app such as Terminal, CC Switch, Antigravity, or Codex)."
                    .to_string(),
            );
        }
        if !screen_recording_granted {
            notes.push(
                "Grant Screen Recording in System Settings -> Privacy & Security -> Screen & System Audio Recording (add the host app such as Terminal, CC Switch, Antigravity, or Codex)."
                    .to_string(),
            );
        }
        PermissionStatus {
            os: "macos".to_string(),
            accessibility_granted,
            screen_recording_granted,
            native_backend_available: true,
            notes,
        }
    }

    fn get_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        let main_id = unsafe { CGMainDisplayID() };
        let mut ids = [0u32; 16];
        let mut count: u32 = 0;
        let err =
            unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &raw mut count) };
        if err != 0 || count == 0 {
            return Err(PlatformError::OsError(format!(
                "CGGetActiveDisplayList failed (status={err}, count={count})"
            )));
        }

        let mut displays = Vec::with_capacity(count as usize);
        for &id in &ids[..count as usize] {
            let bounds = unsafe { CGDisplayBounds(id) };
            let scale_factor = unsafe {
                let mode = CGDisplayCopyDisplayMode(id);
                if mode.is_null() {
                    1.0
                } else {
                    let logical_w = CGDisplayModeGetWidth(mode) as f64;
                    let pixel_w = CGDisplayModeGetPixelWidth(mode) as f64;
                    CGDisplayModeRelease(mode);
                    if logical_w > 0.0 {
                        (pixel_w / logical_w * 100.0).round() / 100.0
                    } else {
                        1.0
                    }
                }
            };
            displays.push(DisplayInfo {
                id,
                x: bounds.origin.x,
                y: bounds.origin.y,
                logical_width: bounds.size.width,
                logical_height: bounds.size.height,
                scale_factor,
                is_primary: id == main_id,
            });
        }
        displays.sort_by_key(|d| (!d.is_primary, d.id));
        Ok(displays)
    }

    fn get_cursor_position(&self) -> Result<Point, PlatformError> {
        let ev = CgEventOwned::new(unsafe { CGEventCreate(std::ptr::null()) })
            .ok_or_else(|| PlatformError::OsError("CGEventCreate failed".to_string()))?;
        let loc = unsafe { CGEventGetLocation(ev.as_ptr()) };
        Ok(Point::new(loc.x, loc.y))
    }

    fn get_frontmost_app(&self) -> Result<Option<AppIdentity>, PlatformError> {
        // Fast path: Accessibility focused application when trusted.
        if unsafe { AXIsProcessTrusted() }
            && let Some(sys) = CfOwned::new(unsafe { AXUIElementCreateSystemWide() })
            && let Some(focused) = unsafe { ax_copy_attr(sys.as_ptr(), "AXFocusedApplication") }
        {
            let mut pid: i32 = 0;
            let err = unsafe { AXUIElementGetPid(focused.as_ptr(), &raw mut pid) };
            if err == K_AX_ERROR_SUCCESS
                && pid > 0
                && let Some(name) = unsafe { ax_get_string(focused.as_ptr(), "AXTitle") }
                && !name.trim().is_empty()
            {
                return Ok(Some(AppIdentity {
                    name,
                    pid: pid as u32,
                }));
            }
        }

        // Permission-free fallback: top layer-0 onscreen window in front-to-back z-order.
        let options =
            K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS;
        let Some(arr) =
            CfOwned::new(unsafe { CGWindowListCopyWindowInfo(options, K_CG_NULL_WINDOW_ID) })
        else {
            return Ok(None);
        };
        let count = unsafe { CFArrayGetCount(arr.as_ptr()) };
        for idx in 0..count {
            let dict = unsafe { CFArrayGetValueAtIndex(arr.as_ptr(), idx) };
            if dict.is_null() || unsafe { CFGetTypeID(dict) != CFDictionaryGetTypeID() } {
                continue;
            }
            let layer =
                unsafe { cf_number_to_i64(cf_dict_get(dict, "kCGWindowLayer")) }.unwrap_or(0);
            if layer != 0 {
                continue;
            }
            let Some(owner) =
                (unsafe { cf_string_to_rust(cf_dict_get(dict, "kCGWindowOwnerName")) })
            else {
                continue;
            };
            if owner.trim().is_empty() || owner == "Window Server" {
                continue;
            }
            let pid = unsafe { cf_number_to_i64(cf_dict_get(dict, "kCGWindowOwnerPID")) }
                .unwrap_or(0) as u32;
            return Ok(Some(AppIdentity { name: owner, pid }));
        }
        Ok(None)
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>, PlatformError> {
        self.query_windows(true)
    }

    fn focus_app(
        &self,
        app_name: &str,
        launch_if_closed: bool,
    ) -> Result<AppIdentity, PlatformError> {
        let trimmed = app_name.trim();
        if trimmed.is_empty() {
            return Err(PlatformError::NotFound(
                "app_name must not be empty".to_string(),
            ));
        }

        let running = self.find_running_app(trimmed)?;
        let target_name = running.as_ref().map(|r| r.name.as_str()).unwrap_or(trimmed);

        if running.is_none() && !launch_if_closed {
            return Err(PlatformError::NotFound(format!(
                "Application '{trimmed}' is not currently running with an open window. Set `launch_if_closed: true` to launch it."
            )));
        }

        if running.is_some() {
            // Pass app name via argv to eliminate any AppleScript string injection.
            let output = Command::new("/usr/bin/osascript")
                .args([
                    "-e",
                    "on run argv",
                    "-e",
                    "tell application (item 1 of argv) to activate",
                    "-e",
                    "end run",
                    "--",
                    target_name,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
                .map_err(|e| PlatformError::OsError(format!("Failed to run osascript: {e}")))?;

            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                return Err(PlatformError::OsError(format!(
                    "Failed to activate '{target_name}': {stderr}"
                )));
            }
        } else {
            let output = Command::new("/usr/bin/open")
                .args(["-a", trimmed])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
                .map_err(|e| PlatformError::OsError(format!("Failed to run `open -a`: {e}")))?;

            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                return Err(PlatformError::NotFound(format!(
                    "Failed to launch application '{trimmed}': {stderr}"
                )));
            }
            thread::sleep(Duration::from_millis(250));
        }

        if let Some(found) = self.find_running_app(target_name)? {
            return Ok(found);
        }
        if let Some(front) = self.get_frontmost_app()? {
            return Ok(front);
        }
        Ok(AppIdentity {
            name: target_name.to_string(),
            pid: running.map(|r| r.pid).unwrap_or(0),
        })
    }

    fn read_ui_tree(
        &self,
        app_name: Option<&str>,
        max_depth: usize,
        max_nodes: usize,
    ) -> Result<UiTreeSnapshot, PlatformError> {
        self.require_accessibility()?;

        let target = if let Some(name) = app_name.map(str::trim).filter(|s| !s.is_empty()) {
            self.find_running_app(name)?.ok_or_else(|| {
                PlatformError::NotFound(format!("No running application matched '{name}'"))
            })?
        } else {
            self.get_frontmost_app()?.ok_or_else(|| {
                PlatformError::NotFound("Unable to determine frontmost application".to_string())
            })?
        };

        let ax_app = CfOwned::new(unsafe { AXUIElementCreateApplication(target.pid as i32) })
            .ok_or_else(|| {
                PlatformError::OsError(format!(
                    "AXUIElementCreateApplication failed for pid {}",
                    target.pid
                ))
            })?;
        unsafe { AXUIElementSetMessagingTimeout(ax_app.as_ptr(), 1.5) };

        // Prefer focused window, then first window in AXWindows, then the application element itself.
        let root_window =
            unsafe { ax_copy_attr(ax_app.as_ptr(), "AXFocusedWindow") }.or_else(|| {
                let arr = unsafe { ax_copy_attr(ax_app.as_ptr(), "AXWindows") }?;
                if unsafe {
                    CFGetTypeID(arr.as_ptr()) == CFArrayGetTypeID()
                        && CFArrayGetCount(arr.as_ptr()) > 0
                } {
                    let first = unsafe { CFArrayGetValueAtIndex(arr.as_ptr(), 0) };
                    if !first.is_null() {
                        return CfOwned::new(unsafe { CFRetain(first) });
                    }
                }
                None
            });

        let mut visit_budget = max_nodes.saturating_mul(25).max(3000);
        let (window_title, roots) = if let Some(win) = root_window {
            let title = unsafe { ax_get_string(win.as_ptr(), "AXTitle") };
            let node = unsafe { walk_ax_element(win.as_ptr(), 0, max_depth, &mut visit_budget) };
            (title, node.into_iter().collect::<Vec<_>>())
        } else {
            let title = unsafe { ax_get_string(ax_app.as_ptr(), "AXTitle") };
            let node = unsafe { walk_ax_element(ax_app.as_ptr(), 0, max_depth, &mut visit_budget) };
            (title, node.into_iter().collect::<Vec<_>>())
        };

        Ok(prune_ui_tree(
            &roots,
            target.name,
            target.pid,
            window_title,
            max_depth,
            max_nodes,
        ))
    }

    fn capture_screenshot(&self, target: ScreenshotTarget) -> Result<CapturedImage, PlatformError> {
        self.require_screen_recording()?;
        let displays = self.get_displays()?;
        let primary = displays
            .iter()
            .find(|d| d.is_primary)
            .or_else(|| displays.first())
            .ok_or_else(|| PlatformError::OsError("No active display found".to_string()))?;

        let seq = SHOT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path =
            std::env::temp_dir().join(format!("desk-pilot-mcp-{}-{seq}.png", std::process::id()));
        let _guard = TempFileGuard(tmp_path.clone());

        let mut cmd = Command::new("/usr/sbin/screencapture");
        cmd.arg("-x")
            .arg("-t")
            .arg("png")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let (origin, logical_width, logical_height, fallback_scale) = match target {
            ScreenshotTarget::FullScreen => {
                cmd.arg("-R").arg(format!(
                    "{},{},{},{}",
                    primary.x.round() as i64,
                    primary.y.round() as i64,
                    primary.logical_width.round() as i64,
                    primary.logical_height.round() as i64,
                ));
                (
                    Point::new(primary.x, primary.y),
                    primary.logical_width,
                    primary.logical_height,
                    primary.scale_factor,
                )
            }
            ScreenshotTarget::Region(rect) => {
                let center = rect.center();
                let scale = displays
                    .iter()
                    .find(|d| d.bounds().contains(center))
                    .map(|d| d.scale_factor)
                    .unwrap_or(primary.scale_factor);
                cmd.arg("-R").arg(format!(
                    "{},{},{},{}",
                    rect.x.round() as i64,
                    rect.y.round() as i64,
                    rect.width.round().max(1.0) as i64,
                    rect.height.round().max(1.0) as i64,
                ));
                (Point::new(rect.x, rect.y), rect.width, rect.height, scale)
            }
            ScreenshotTarget::AppWindow { app_name } => {
                let q = app_name.trim().to_lowercase();
                let windows = self.list_windows()?;
                let win = windows
                    .iter()
                    .find(|w| w.app_name.to_lowercase() == q)
                    .or_else(|| {
                        windows
                            .iter()
                            .find(|w| w.app_name.to_lowercase().contains(&q))
                    })
                    .ok_or_else(|| {
                        PlatformError::NotFound(format!(
                            "No visible onscreen window found for application '{app_name}'"
                        ))
                    })?;
                let center = win.bounds.center();
                let scale = displays
                    .iter()
                    .find(|d| d.bounds().contains(center))
                    .map(|d| d.scale_factor)
                    .unwrap_or(primary.scale_factor);
                cmd.arg("-o").arg("-l").arg(win.window_id.to_string());
                (
                    Point::new(win.bounds.x, win.bounds.y),
                    win.bounds.width,
                    win.bounds.height,
                    scale,
                )
            }
        };

        cmd.arg(&tmp_path);
        let output = cmd.output().map_err(|e| {
            PlatformError::OsError(format!("Failed to invoke /usr/sbin/screencapture: {e}"))
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(PlatformError::OsError(format!(
                "screencapture failed (status {}): {stderr}",
                output.status
            )));
        }

        let img = image::open(&tmp_path)
            .map_err(|e| PlatformError::OsError(format!("Failed to decode screenshot PNG: {e}")))?;

        let measured_scale = if logical_width > 0.0 {
            let ratio = f64::from(img.width()) / logical_width;
            if ratio.is_finite() && ratio > 0.25 {
                (ratio * 100.0).round() / 100.0
            } else {
                fallback_scale
            }
        } else {
            fallback_scale
        };

        Ok(CapturedImage {
            image: img,
            origin,
            logical_width,
            logical_height,
            scale_factor: measured_scale,
        })
    }

    fn mouse_move(&self, x: f64, y: f64) -> Result<(), PlatformError> {
        self.require_accessibility()?;
        self.post_mouse_event(
            K_CG_EVENT_MOUSE_MOVED,
            Point::new(x, y),
            K_CG_MOUSE_BUTTON_LEFT,
            None,
        )
    }

    fn mouse_click(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        clicks: u32,
    ) -> Result<(), PlatformError> {
        self.require_accessibility()?;
        let pt = Point::new(x, y);
        let (down_type, up_type, cg_btn) = match button {
            MouseButton::Left => (
                K_CG_EVENT_LEFT_MOUSE_DOWN,
                K_CG_EVENT_LEFT_MOUSE_UP,
                K_CG_MOUSE_BUTTON_LEFT,
            ),
            MouseButton::Right => (
                K_CG_EVENT_RIGHT_MOUSE_DOWN,
                K_CG_EVENT_RIGHT_MOUSE_UP,
                K_CG_MOUSE_BUTTON_RIGHT,
            ),
        };

        // Move pointer into place first so hover-sensitive UI responds accurately.
        self.post_mouse_event(K_CG_EVENT_MOUSE_MOVED, pt, K_CG_MOUSE_BUTTON_LEFT, None)?;
        thread::sleep(Duration::from_millis(8));

        let count = clicks.clamp(1, 3);
        for click_index in 1..=count {
            self.post_mouse_event(down_type, pt, cg_btn, Some(i64::from(click_index)))?;
            thread::sleep(Duration::from_millis(10));
            self.post_mouse_event(up_type, pt, cg_btn, Some(i64::from(click_index)))?;
            if click_index < count {
                thread::sleep(Duration::from_millis(35));
            }
        }
        Ok(())
    }

    fn mouse_drag(&self, start: Point, end: Point) -> Result<(), PlatformError> {
        self.require_accessibility()?;
        self.post_mouse_event(K_CG_EVENT_MOUSE_MOVED, start, K_CG_MOUSE_BUTTON_LEFT, None)?;
        thread::sleep(Duration::from_millis(10));
        self.post_mouse_event(
            K_CG_EVENT_LEFT_MOUSE_DOWN,
            start,
            K_CG_MOUSE_BUTTON_LEFT,
            Some(1),
        )?;
        thread::sleep(Duration::from_millis(15));

        let steps = 12usize;
        for step in 1..=steps {
            let t = step as f64 / steps as f64;
            let pt = Point::new(
                start.x + (end.x - start.x) * t,
                start.y + (end.y - start.y) * t,
            );
            self.post_mouse_event(
                K_CG_EVENT_LEFT_MOUSE_DRAGGED,
                pt,
                K_CG_MOUSE_BUTTON_LEFT,
                None,
            )?;
            thread::sleep(Duration::from_millis(8));
        }

        self.post_mouse_event(
            K_CG_EVENT_LEFT_MOUSE_UP,
            end,
            K_CG_MOUSE_BUTTON_LEFT,
            Some(1),
        )
    }

    fn scroll(&self, x: f64, y: f64, delta_x: i32, delta_y: i32) -> Result<(), PlatformError> {
        self.require_accessibility()?;
        self.post_mouse_event(
            K_CG_EVENT_MOUSE_MOVED,
            Point::new(x, y),
            K_CG_MOUSE_BUTTON_LEFT,
            None,
        )?;
        thread::sleep(Duration::from_millis(10));

        let src = self.event_source();
        let src_ptr = src.as_ref().map_or(std::ptr::null(), CfOwned::as_ptr);
        let ev = CgEventOwned::new(unsafe {
            CGEventCreateScrollWheelEvent2(
                src_ptr,
                K_CG_SCROLL_EVENT_UNIT_PIXEL,
                2,
                delta_y,
                delta_x,
                0,
            )
        })
        .ok_or_else(|| {
            PlatformError::OsError("CGEventCreateScrollWheelEvent2 failed".to_string())
        })?;
        unsafe { CGEventPost(K_CG_HID_EVENT_TAP, ev.as_ptr()) };
        Ok(())
    }

    fn type_text_direct(&self, text: &str) -> Result<(), PlatformError> {
        self.require_accessibility()?;
        for ch in text.chars() {
            self.post_unicode_char(ch)?;
            thread::sleep(Duration::from_millis(3));
        }
        Ok(())
    }

    fn press_hotkey(&self, hotkey: &NormalizedHotkey) -> Result<(), PlatformError> {
        self.require_accessibility()?;
        let keycode = macos_virtual_keycode(&hotkey.key).ok_or_else(|| {
            PlatformError::OsError(format!(
                "No macOS virtual keycode mapping for normalized key '{}'",
                hotkey.key
            ))
        })?;

        let mut flags: u64 = 0;
        for modifier in &hotkey.modifiers {
            flags |= match modifier {
                ModifierKey::Cmd => K_CG_EVENT_FLAG_MASK_COMMAND,
                ModifierKey::Ctrl => K_CG_EVENT_FLAG_MASK_CONTROL,
                ModifierKey::Alt => K_CG_EVENT_FLAG_MASK_ALTERNATE,
                ModifierKey::Shift => K_CG_EVENT_FLAG_MASK_SHIFT,
            };
        }
        self.post_keycode(keycode, flags)
    }

    fn clipboard_get_text(&self) -> Result<Option<String>, PlatformError> {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            match cb.get_text() {
                Ok(text) => return Ok(Some(text)),
                Err(arboard::Error::ContentNotAvailable) => return Ok(None),
                Err(_) => {}
            }
        }
        let output = Command::new("/usr/bin/pbpaste")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| PlatformError::OsError(format!("pbpaste failed: {e}")))?;
        if output.status.success() {
            Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned()))
        } else {
            Ok(None)
        }
    }

    fn clipboard_set_text(&self, text: &str) -> Result<(), PlatformError> {
        if let Ok(mut cb) = arboard::Clipboard::new()
            && cb.set_text(text.to_string()).is_ok()
        {
            return Ok(());
        }
        let mut child = Command::new("/usr/bin/pbcopy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| PlatformError::OsError(format!("pbcopy failed to spawn: {e}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|e| PlatformError::OsError(format!("pbcopy write failed: {e}")))?;
        }
        let status = child
            .wait()
            .map_err(|e| PlatformError::OsError(format!("pbcopy wait failed: {e}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::OsError(format!(
                "pbcopy exited with status {status}"
            )))
        }
    }
}

/// Maps normalized key names to Apple ANSI virtual keycodes (`HIToolbox/Events.h`).
fn macos_virtual_keycode(key: &str) -> Option<u16> {
    match key {
        "a" => Some(0x00),
        "s" => Some(0x01),
        "d" => Some(0x02),
        "f" => Some(0x03),
        "h" => Some(0x04),
        "g" => Some(0x05),
        "z" => Some(0x06),
        "x" => Some(0x07),
        "c" => Some(0x08),
        "v" => Some(0x09),
        "b" => Some(0x0B),
        "q" => Some(0x0C),
        "w" => Some(0x0D),
        "e" => Some(0x0E),
        "r" => Some(0x0F),
        "y" => Some(0x10),
        "t" => Some(0x11),
        "1" => Some(0x12),
        "2" => Some(0x13),
        "3" => Some(0x14),
        "4" => Some(0x15),
        "6" => Some(0x16),
        "5" => Some(0x17),
        "=" => Some(0x18),
        "9" => Some(0x19),
        "7" => Some(0x1A),
        "-" => Some(0x1B),
        "8" => Some(0x1C),
        "0" => Some(0x1D),
        "]" => Some(0x1E),
        "o" => Some(0x1F),
        "u" => Some(0x20),
        "[" => Some(0x21),
        "i" => Some(0x22),
        "p" => Some(0x23),
        "enter" => Some(0x24),
        "l" => Some(0x25),
        "j" => Some(0x26),
        "'" => Some(0x27),
        "k" => Some(0x28),
        ";" => Some(0x29),
        "\\" => Some(0x2A),
        "," => Some(0x2B),
        "/" => Some(0x2C),
        "n" => Some(0x2D),
        "m" => Some(0x2E),
        "." => Some(0x2F),
        "tab" => Some(0x30),
        "space" => Some(0x31),
        "`" => Some(0x32),
        "backspace" => Some(0x33),
        "escape" => Some(0x35),
        "f1" => Some(0x7A),
        "f2" => Some(0x78),
        "f3" => Some(0x63),
        "f4" => Some(0x76),
        "f5" => Some(0x60),
        "f6" => Some(0x61),
        "f7" => Some(0x62),
        "f8" => Some(0x64),
        "f9" => Some(0x65),
        "f10" => Some(0x6D),
        "f11" => Some(0x67),
        "f12" => Some(0x6F),
        "home" => Some(0x73),
        "pageup" => Some(0x74),
        "delete" => Some(0x75),
        "end" => Some(0x77),
        "pagedown" => Some(0x79),
        "left" => Some(0x7B),
        "right" => Some(0x7C),
        "down" => Some(0x7D),
        "up" => Some(0x7E),
        _ => None,
    }
}
