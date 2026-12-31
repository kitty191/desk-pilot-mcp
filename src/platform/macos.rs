#![cfg(target_os = "macos")]

use std::collections::HashSet;
use std::ffi::{CStr, c_char, c_void};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::coords::{DisplayInfo, Point, Rect, split_scroll_deltas};
use crate::platform::{
    AppIdentity, CapturedImage, MouseButton, PermissionStatus, PlatformBackend, PlatformError,
    PointHitInfo, PointHitResult, RawUiTreeCapture, ScreenshotTarget, WindowInfo,
    looks_like_stage_manager_thumbnail, select_best_window_index,
};
use crate::safety::{ModifierKey, NormalizedHotkey};
use crate::ui_tree::{
    RawUiNode, WINDOW_BOUNDS_TOLERANCE, identity_scan_depth, rects_within_tolerance,
};

// ---------------------------------------------------------------------------
// Minimal, RAII-managed macOS CoreFoundation / CoreGraphics / Accessibility /
// Objective-C (AppKit NSWorkspace & NSRunningApplication) FFI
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
type ObjcId = *mut c_void;
type ObjcSel = *mut c_void;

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
const K_AX_ERROR_ATTRIBUTE_UNSUPPORTED: i32 = -25205;
const K_AX_ERROR_NOT_IMPLEMENTED: i32 = -25208;
const K_AX_ERROR_API_DISABLED: i32 = -25211;
const K_AX_ERROR_NO_VALUE: i32 = -25212;
const K_AX_VALUE_TYPE_CG_POINT: i32 = 1;
const K_AX_VALUE_TYPE_CG_SIZE: i32 = 2;

/// `NSApplicationActivateAllWindows | NSApplicationActivateIgnoringOtherApps`
const NS_APP_ACTIVATE_ALL_AND_IGNORING_OTHERS: usize = (1 << 0) | (1 << 1);
const NS_ACTIVATION_POLICY_REGULAR: isize = 0;
const NS_ACTIVATION_POLICY_ACCESSORY: isize = 1;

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
    static kCFBooleanTrue: CFBooleanRef;
    static kCFBooleanFalse: CFBooleanRef;

    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFEqual(left: CFTypeRef, right: CFTypeRef) -> u8;
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFStringGetTypeID() -> CFTypeID;
    fn CFArrayGetTypeID() -> CFTypeID;
    fn CFDictionaryGetTypeID() -> CFTypeID;
    fn CFNumberGetTypeID() -> CFTypeID;
    fn CFBooleanGetTypeID() -> CFTypeID;
    fn CFURLGetTypeID() -> CFTypeID;
    fn CFURLGetString(url: CFTypeRef) -> CFStringRef;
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
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> i32;
    fn AXUIElementGetPid(element: AXUIElementRef, pid: *mut i32) -> i32;
    fn AXUIElementCopyElementAtPosition(
        application: AXUIElementRef,
        x: f32,
        y: f32,
        element: *mut AXUIElementRef,
    ) -> i32;
    fn AXValueGetValue(value: AXValueRef, value_type: i32, value_ptr: *mut c_void) -> bool;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, timeout_in_seconds: f32) -> i32;
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> ObjcId;
    fn sel_registerName(name: *const c_char) -> ObjcSel;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

unsafe extern "C" {
    /// Returns live process IDs directly from the macOS kernel (`libproc` / `libSystem`),
    /// avoiding `NSWorkspace.runningApplications` which freezes without a main `NSRunLoop`.
    fn proc_listallpids(buffer: *mut c_void, buffersize: i32) -> i32;
}

/// RAII Objective-C autorelease pool guard so worker threads never leak temporary NSObjects.
struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    fn push() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { objc_autoreleasePoolPop(self.0) };
        }
    }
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

// ---------------------------------------------------------------------------
// Objective-C / AppKit NSWorkspace & NSRunningApplication helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RunningAppInfo {
    pid: u32,
    localized_name: String,
    bundle_name: Option<String>,
    bundle_id: Option<String>,
    is_hidden: bool,
    activation_policy: isize,
}

impl RunningAppInfo {
    fn to_identity(&self) -> AppIdentity {
        AppIdentity {
            name: self.localized_name.clone(),
            pid: self.pid,
            bundle_name: self.bundle_name.clone(),
            bundle_id: self.bundle_id.clone(),
        }
    }

    fn matches_exact(&self, q_lower: &str) -> bool {
        self.localized_name.to_lowercase() == q_lower
            || self
                .bundle_name
                .as_deref()
                .is_some_and(|b| b.to_lowercase() == q_lower)
            || self
                .bundle_id
                .as_deref()
                .is_some_and(|b| b.to_lowercase() == q_lower)
    }

    fn matches_contains(&self, q_lower: &str) -> bool {
        self.localized_name.to_lowercase().contains(q_lower)
            || self
                .bundle_name
                .as_deref()
                .is_some_and(|b| b.to_lowercase().contains(q_lower))
            || self
                .bundle_id
                .as_deref()
                .is_some_and(|b| b.to_lowercase().contains(q_lower))
    }
}

unsafe fn objc_class(name: &CStr) -> ObjcId {
    unsafe { objc_getClass(name.as_ptr()) }
}

unsafe fn objc_sel(name: &CStr) -> ObjcSel {
    unsafe { sel_registerName(name.as_ptr()) }
}

unsafe fn msg_send_0_id(obj: ObjcId, sel: ObjcSel) -> ObjcId {
    let f: unsafe extern "C" fn(ObjcId, ObjcSel) -> ObjcId =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, sel) }
}

unsafe fn msg_send_0_i32(obj: ObjcId, sel: ObjcSel) -> i32 {
    let f: unsafe extern "C" fn(ObjcId, ObjcSel) -> i32 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, sel) }
}

unsafe fn msg_send_0_isize(obj: ObjcId, sel: ObjcSel) -> isize {
    let f: unsafe extern "C" fn(ObjcId, ObjcSel) -> isize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, sel) }
}

unsafe fn msg_send_0_i8(obj: ObjcId, sel: ObjcSel) -> i8 {
    let f: unsafe extern "C" fn(ObjcId, ObjcSel) -> i8 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, sel) }
}

unsafe fn msg_send_0_cstr(obj: ObjcId, sel: ObjcSel) -> *const c_char {
    let f: unsafe extern "C" fn(ObjcId, ObjcSel) -> *const c_char =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, sel) }
}

unsafe fn msg_send_1_i32_id(obj: ObjcId, sel: ObjcSel, arg: i32) -> ObjcId {
    let f: unsafe extern "C" fn(ObjcId, ObjcSel, i32) -> ObjcId =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, sel, arg) }
}

unsafe fn msg_send_1_usize_i8(obj: ObjcId, sel: ObjcSel, arg: usize) -> i8 {
    let f: unsafe extern "C" fn(ObjcId, ObjcSel, usize) -> i8 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, sel, arg) }
}

unsafe fn ns_string_to_rust(ns_str: ObjcId) -> Option<String> {
    if ns_str.is_null() {
        return None;
    }
    let sel_utf8 = unsafe { objc_sel(c"UTF8String") };
    let cptr = unsafe { msg_send_0_cstr(ns_str, sel_utf8) };
    if cptr.is_null() {
        return None;
    }
    Some(
        unsafe { CStr::from_ptr(cptr) }
            .to_string_lossy()
            .into_owned(),
    )
}

unsafe fn running_app_from_ns(ns_app: ObjcId) -> Option<RunningAppInfo> {
    if ns_app.is_null() {
        return None;
    }
    let pid_i32 = unsafe { msg_send_0_i32(ns_app, objc_sel(c"processIdentifier")) };
    if pid_i32 <= 0 {
        return None;
    }
    let localized_name =
        unsafe { ns_string_to_rust(msg_send_0_id(ns_app, objc_sel(c"localizedName"))) }
            .unwrap_or_default();
    let bundle_id =
        unsafe { ns_string_to_rust(msg_send_0_id(ns_app, objc_sel(c"bundleIdentifier"))) };
    let bundle_url = unsafe { msg_send_0_id(ns_app, objc_sel(c"bundleURL")) };
    let bundle_name = if !bundle_url.is_null() {
        unsafe { ns_string_to_rust(msg_send_0_id(bundle_url, objc_sel(c"lastPathComponent"))) }
            .map(|s| s.strip_suffix(".app").unwrap_or(&s).to_string())
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let display_name = if !localized_name.trim().is_empty() {
        localized_name
    } else if let Some(ref b) = bundle_name {
        b.clone()
    } else {
        return None;
    };

    let is_hidden = unsafe { msg_send_0_i8(ns_app, objc_sel(c"isHidden")) } != 0;
    let activation_policy = unsafe { msg_send_0_isize(ns_app, objc_sel(c"activationPolicy")) };

    Some(RunningAppInfo {
        pid: pid_i32 as u32,
        localized_name: display_name,
        bundle_name,
        bundle_id,
        is_hidden,
        activation_policy,
    })
}

/// Queries LaunchServices LIVE for a specific PID via
/// `[NSRunningApplication runningApplicationWithProcessIdentifier:pid]`.
/// Unlike `NSWorkspace.sharedWorkspace.runningApplications` / `frontmostApplication`,
/// per-PID lookup does not depend on a running AppKit main `NSRunLoop`.
fn ns_running_app_for_pid(pid: u32) -> Option<RunningAppInfo> {
    if pid == 0 {
        return None;
    }
    let _pool = AutoreleasePool::push();
    let cls = unsafe { objc_class(c"NSRunningApplication") };
    if cls.is_null() {
        return None;
    }
    let app = unsafe {
        msg_send_1_i32_id(
            cls,
            objc_sel(c"runningApplicationWithProcessIdentifier:"),
            pid as i32,
        )
    };
    unsafe { running_app_from_ns(app) }
}

/// Lists all live kernel PIDs via `proc_listallpids`.
fn list_all_live_pids() -> Vec<u32> {
    let count_hint = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    if count_hint <= 0 {
        return Vec::new();
    }
    let capacity = (count_hint as usize).saturating_add(64);
    let mut pids = vec![0i32; capacity];
    let byte_len = (pids.len() * std::mem::size_of::<i32>()) as i32;
    let filled = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), byte_len) };
    if filled <= 0 {
        return Vec::new();
    }
    let count = (filled as usize).min(pids.len());
    pids[..count]
        .iter()
        .copied()
        .filter(|&p| p > 0)
        .map(|p| p as u32)
        .collect()
}

fn ns_activate_running_pid(pid: u32) -> Option<RunningAppInfo> {
    let _pool = AutoreleasePool::push();
    let cls = unsafe { objc_class(c"NSRunningApplication") };
    if cls.is_null() {
        return None;
    }
    let app = unsafe {
        msg_send_1_i32_id(
            cls,
            objc_sel(c"runningApplicationWithProcessIdentifier:"),
            pid as i32,
        )
    };
    if app.is_null() {
        return None;
    }
    let info = unsafe { running_app_from_ns(app) }?;
    if info.is_hidden {
        let _ = unsafe { msg_send_0_i8(app, objc_sel(c"unhide")) };
    }
    let _ = unsafe {
        msg_send_1_usize_i8(
            app,
            objc_sel(c"activateWithOptions:"),
            NS_APP_ACTIVATE_ALL_AND_IGNORING_OTHERS,
        )
    };
    Some(info)
}

// ---------------------------------------------------------------------------
// CoreFoundation & Accessibility helpers
// ---------------------------------------------------------------------------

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

unsafe fn ax_set_attr(element: AXUIElementRef, attr: &str, value: CFTypeRef) {
    if let Some(cf_attr) = cf_string(attr) {
        let _ = unsafe { AXUIElementSetAttributeValue(element, cf_attr.as_ptr(), value) };
    }
}

unsafe fn ax_perform_action(element: AXUIElementRef, action: &str) {
    if let Some(cf_action) = cf_string(action) {
        let _ = unsafe { AXUIElementPerformAction(element, cf_action.as_ptr()) };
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

// Keep tree collection and point verification on the same title precedence.
unsafe fn ax_control_title(element: AXUIElementRef) -> Option<String> {
    unsafe { ax_get_string(element, "AXTitle") }
        .filter(|title| !title.trim().is_empty())
        .or_else(|| {
            unsafe { ax_get_string(element, "AXPlaceholderValue") }
                .filter(|title| !title.trim().is_empty())
        })
}

// Finder's icon view exposes selectable entries as images with a file URL.
fn ax_finder_item_url(element: AXUIElementRef) -> Option<String> {
    let url = unsafe { ax_copy_attr(element, "AXURL") }?;
    let value = if unsafe { CFGetTypeID(url.as_ptr()) == CFURLGetTypeID() } {
        unsafe { CFURLGetString(url.as_ptr()) }
    } else {
        url.as_ptr()
    };
    unsafe { cf_string_to_rust(value) }.filter(|url| url.starts_with("file://"))
}

fn ax_control_identity(
    element: AXUIElementRef,
    finder_image: bool,
) -> (Option<String>, Option<String>) {
    if finder_image && let Some(url) = ax_finder_item_url(element) {
        return (Some("AXFinderItem".to_owned()), Some(url));
    }
    unsafe {
        (
            ax_get_string(element, "AXSubrole"),
            ax_get_string(element, "AXIdentifier"),
        )
    }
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

fn ax_focused_or_main_window(app: AXUIElementRef) -> Option<CfOwned> {
    unsafe { ax_copy_attr(app, "AXFocusedWindow") }
        .or_else(|| unsafe { ax_copy_attr(app, "AXMainWindow") })
}

fn ax_preferred_window(app: AXUIElementRef) -> Option<CfOwned> {
    ax_focused_or_main_window(app).or_else(|| {
        let arr = unsafe { ax_copy_attr(app, "AXWindows") }?;
        if unsafe {
            CFGetTypeID(arr.as_ptr()) == CFArrayGetTypeID() && CFArrayGetCount(arr.as_ptr()) > 0
        } {
            let first = unsafe { CFArrayGetValueAtIndex(arr.as_ptr(), 0) };
            if !first.is_null() {
                return CfOwned::new(unsafe { CFRetain(first) });
            }
        }
        None
    })
}

fn ax_confirm_window_title(app: AXUIElementRef, title: &str) -> Result<CfOwned, PlatformError> {
    ax_focused_or_main_window(app)
        .filter(|window| {
            unsafe { ax_get_string(window.as_ptr(), "AXTitle") }.as_deref() == Some(title)
        })
        .ok_or(PlatformError::WindowNotConfirmed)
}

fn ax_unique_window(app: AXUIElementRef, title: &str) -> Result<CfOwned, PlatformError> {
    let windows = unsafe { ax_copy_attr(app, "AXWindows") }
        .filter(|array| unsafe { CFGetTypeID(array.as_ptr()) == CFArrayGetTypeID() })
        .ok_or(PlatformError::WindowNotConfirmed)?;
    let mut matched = None;
    for index in 0..unsafe { CFArrayGetCount(windows.as_ptr()) } {
        let window = unsafe { CFArrayGetValueAtIndex(windows.as_ptr(), index) };
        if !window.is_null()
            && unsafe { ax_get_string(window, "AXTitle") }.as_deref() == Some(title)
        {
            if matched.is_some() {
                return Err(PlatformError::WindowNotConfirmed);
            }
            matched = CfOwned::new(unsafe { CFRetain(window) });
        }
    }
    matched.ok_or(PlatformError::WindowNotConfirmed)
}

/// Raises and unminimizes an application's main window via Accessibility.
fn ax_raise_app_windows(pid: u32) {
    if !unsafe { AXIsProcessTrusted() } {
        return;
    }
    let Some(ax_app) = CfOwned::new(unsafe { AXUIElementCreateApplication(pid as i32) }) else {
        return;
    };
    unsafe {
        AXUIElementSetMessagingTimeout(ax_app.as_ptr(), 1.0);
        ax_set_attr(ax_app.as_ptr(), "AXFrontmost", kCFBooleanTrue);
    }

    if let Some(win) = ax_preferred_window(ax_app.as_ptr()) {
        unsafe {
            if ax_get_bool(win.as_ptr(), "AXMinimized") == Some(true) {
                ax_set_attr(win.as_ptr(), "AXMinimized", kCFBooleanFalse);
            }
            ax_perform_action(win.as_ptr(), "AXRaise");
        }
    }
}

unsafe fn walk_ax_element(
    element: AXUIElementRef,
    is_finder: bool,
    depth: usize,
    max_depth: usize,
    remaining_budget: &mut usize,
    raw_truncated: &mut bool,
) -> Option<RawUiNode> {
    if depth > max_depth || element.is_null() {
        return None;
    }
    if *remaining_budget == 0 {
        *raw_truncated = true;
        return None;
    }
    *remaining_budget -= 1;

    let role = unsafe { ax_get_string(element, "AXRole") }.unwrap_or_else(|| "AXUnknown".into());
    let (subrole, identifier) = ax_control_identity(element, is_finder && role == "AXImage");
    let title = unsafe { ax_control_title(element) };
    let value = unsafe { ax_get_string(element, "AXValue") };
    let description = unsafe { ax_get_string(element, "AXDescription") }
        .or_else(|| unsafe { ax_get_string(element, "AXHelp") });
    let bounds = unsafe { ax_get_bounds(element) };
    let enabled = unsafe { ax_get_bool(element, "AXEnabled") }.unwrap_or(true);
    let hidden = unsafe { ax_get_bool(element, "AXHidden") }.unwrap_or(false);
    let modal = unsafe { ax_get_bool(element, "AXModal") }.unwrap_or(false);

    let mut children = Vec::new();
    if !hidden {
        let children_cf = unsafe { ax_copy_attr(element, "AXVisibleChildren") }
            .filter(|arr| unsafe {
                CFGetTypeID(arr.as_ptr()) == CFArrayGetTypeID() && CFArrayGetCount(arr.as_ptr()) > 0
            })
            .or_else(|| unsafe { ax_copy_attr(element, "AXChildren") });

        if let Some(arr) = children_cf
            && unsafe { CFGetTypeID(arr.as_ptr()) == CFArrayGetTypeID() }
        {
            let count = unsafe { CFArrayGetCount(arr.as_ptr()) };
            if depth >= max_depth {
                if count > 0 {
                    *raw_truncated = true;
                }
            } else {
                let ax_type_id = unsafe { AXUIElementGetTypeID() };
                for idx in 0..count {
                    if *remaining_budget == 0 {
                        *raw_truncated = true;
                        break;
                    }
                    let child_ptr = unsafe { CFArrayGetValueAtIndex(arr.as_ptr(), idx) };
                    if !child_ptr.is_null()
                        && unsafe { CFGetTypeID(child_ptr) == ax_type_id }
                        && let Some(child_node) = unsafe {
                            walk_ax_element(
                                child_ptr,
                                is_finder,
                                depth + 1,
                                max_depth,
                                remaining_budget,
                                raw_truncated,
                            )
                        }
                    {
                        children.push(child_node);
                    }
                }
            }
        }
    }

    Some(RawUiNode {
        role,
        subrole,
        identifier,
        title,
        value,
        description,
        bounds,
        enabled,
        visible: !hidden,
        modal,
        children,
    })
}

fn is_internal_compositor_owner(owner: &str) -> bool {
    matches!(owner, "WindowManager" | "Window Server")
}

fn match_running_apps(apps: &[RunningAppInfo], q_lower: &str) -> Option<AppIdentity> {
    // Priority 1: Exact match among regular GUI apps.
    if let Some(app) = apps
        .iter()
        .find(|a| a.activation_policy == NS_ACTIVATION_POLICY_REGULAR && a.matches_exact(q_lower))
    {
        return Some(app.to_identity());
    }
    // Priority 2: Exact match among accessory apps.
    if let Some(app) = apps
        .iter()
        .find(|a| a.activation_policy == NS_ACTIVATION_POLICY_ACCESSORY && a.matches_exact(q_lower))
    {
        return Some(app.to_identity());
    }
    // Priority 3: Substring match among regular GUI apps.
    if let Some(app) = apps.iter().find(|a| {
        a.activation_policy == NS_ACTIVATION_POLICY_REGULAR && a.matches_contains(q_lower)
    }) {
        return Some(app.to_identity());
    }
    // Priority 4: Substring match among accessory apps.
    if let Some(app) = apps.iter().find(|a| {
        a.activation_policy == NS_ACTIVATION_POLICY_ACCESSORY && a.matches_contains(q_lower)
    }) {
        return Some(app.to_identity());
    }
    None
}

/// Native macOS backend powered by CoreGraphics, ApplicationServices (`AXUIElement`),
/// AppKit (`NSWorkspace` / `NSRunningApplication`), `NSPasteboard` and `arboard`,
/// and macOS built-in `/usr/sbin/screencapture`.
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
            if app_name.trim().is_empty() || is_internal_compositor_owner(&app_name) {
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

            let is_stage_manager_thumbnail =
                !is_frontmost && is_onscreen && looks_like_stage_manager_thumbnail(bounds);

            windows.push(WindowInfo {
                window_id,
                app_name,
                pid,
                title,
                bounds,
                is_minimized: !is_onscreen,
                is_frontmost,
                is_stage_manager_thumbnail,
            });
        }

        Ok(windows)
    }

    /// Finds a live running macOS application matching localized name (e.g. `"计算器"`),
    /// canonical English `.app` bundle name (e.g. `"Calculator"`), or bundle ID
    /// (e.g. `"com.apple.calculator"`).
    ///
    /// Queries live `CGWindowListCopyWindowInfo` PIDs first (<1ms fast path), then falls back
    /// to live kernel PIDs via `proc_listallpids` + per-PID `NSRunningApplication` lookup so
    /// newly launched or zero-window apps are discovered immediately without a main `NSRunLoop`.
    fn find_running_app(&self, query: &str) -> Result<Option<AppIdentity>, PlatformError> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Ok(None);
        }

        // Fast path (<1ms): inspect unique PIDs from live WindowServer window list.
        let all_windows = self.query_windows(false)?;
        let mut seen_pids = HashSet::new();
        let mut window_apps = Vec::new();
        for w in &all_windows {
            if seen_pids.insert(w.pid)
                && let Some(info) = ns_running_app_for_pid(w.pid)
            {
                window_apps.push(info);
            }
        }
        if let Some(matched) = match_running_apps(&window_apps, &q) {
            return Ok(Some(matched));
        }

        // Complete live path: scan kernel PIDs via `proc_listallpids` to catch freshly launched
        // apps before their first window appears and running GUI apps with 0 open windows.
        let mut extra_apps = Vec::new();
        for pid in list_all_live_pids() {
            if seen_pids.insert(pid)
                && let Some(info) = ns_running_app_for_pid(pid)
                && (info.activation_policy == NS_ACTIVATION_POLICY_REGULAR
                    || info.activation_policy == NS_ACTIVATION_POLICY_ACCESSORY)
            {
                extra_apps.push(info);
            }
        }
        if let Some(matched) = match_running_apps(&extra_apps, &q) {
            return Ok(Some(matched));
        }

        // Final fallback: direct CGWindowList owner name match for non-bundle GUI processes.
        if let Some(w) = all_windows.iter().find(|w| w.app_name.to_lowercase() == q) {
            return Ok(Some(AppIdentity {
                name: w.app_name.clone(),
                pid: w.pid,
                bundle_name: None,
                bundle_id: None,
            }));
        }
        if let Some(w) = all_windows
            .iter()
            .find(|w| w.app_name.to_lowercase().contains(&q))
        {
            return Ok(Some(AppIdentity {
                name: w.app_name.clone(),
                pid: w.pid,
                bundle_name: None,
                bundle_id: None,
            }));
        }

        Ok(None)
    }

    fn activate_and_verify_pid(&self, pid: u32) -> Result<AppIdentity, PlatformError> {
        let starts_collapsed = self.has_stage_manager_window(pid);
        let info = ns_activate_running_pid(pid).ok_or_else(|| {
            PlatformError::NotFound(format!("No running macOS application found with pid {pid}"))
        })?;
        ax_raise_app_windows(pid);

        let deadline = Instant::now() + Duration::from_millis(2000);
        let mut last_retry = Instant::now();

        loop {
            let mut frontmost = self.get_frontmost_app().ok().flatten();
            if let Some(front) = &frontmost
                && front.pid == pid
            {
                if !starts_collapsed && !self.has_stage_manager_window(pid) {
                    return Ok(front.clone());
                }
                self.wait_for_expanded_window(pid, deadline);
                frontmost = self.get_frontmost_app().ok().flatten();
                if let Some(front) = &frontmost
                    && front.pid == pid
                {
                    return Ok(front.clone());
                }
            }

            let now = Instant::now();
            if now >= deadline {
                return Err(PlatformError::FocusNotConfirmed {
                    target: info.localized_name,
                    pid,
                    observed: frontmost
                        .map(|app| format!("'{}' (pid {})", app.name, app.pid))
                        .unwrap_or_else(|| "unknown".to_string()),
                });
            }

            if now.saturating_duration_since(last_retry) >= Duration::from_millis(250) {
                last_retry = now;
                if ns_activate_running_pid(pid).is_none() {
                    return Err(PlatformError::NotFound(format!(
                        "Application '{}' (pid {pid}) exited during activation.",
                        info.localized_name
                    )));
                }
                ax_raise_app_windows(pid);
            }
            thread::sleep(Duration::from_millis(30));
        }
    }

    fn has_stage_manager_window(&self, pid: u32) -> bool {
        self.query_windows(true).is_ok_and(|windows| {
            let mut owned = windows.iter().filter(|window| window.pid == pid).peekable();
            owned.peek().is_some()
                && owned.all(|window| looks_like_stage_manager_thumbnail(window.bounds))
        })
    }

    fn raise_verified_window(
        &self,
        pid: u32,
        title: &str,
        expected_id: Option<u32>,
    ) -> Result<AppIdentity, PlatformError> {
        let ax_app = CfOwned::new(unsafe { AXUIElementCreateApplication(pid as i32) })
            .ok_or(PlatformError::WindowNotConfirmed)?;
        unsafe { AXUIElementSetMessagingTimeout(ax_app.as_ptr(), 0.15) };
        let window = ax_unique_window(ax_app.as_ptr(), title)?;
        if !self
            .get_frontmost_app()?
            .is_some_and(|front| front.pid == pid)
        {
            ns_activate_running_pid(pid).ok_or(PlatformError::WindowNotConfirmed)?;
        }
        unsafe {
            ax_set_attr(ax_app.as_ptr(), "AXFrontmost", kCFBooleanTrue);
            if ax_get_bool(window.as_ptr(), "AXMinimized") == Some(true) {
                ax_set_attr(window.as_ptr(), "AXMinimized", kCFBooleanFalse);
            }
            ax_set_attr(window.as_ptr(), "AXMain", kCFBooleanTrue);
            ax_perform_action(window.as_ptr(), "AXRaise");
        }
        let deadline = Instant::now() + Duration::from_millis(700);
        let mut previous = None;
        loop {
            let frame = if let Some(focused) =
                unsafe { ax_copy_attr(ax_app.as_ptr(), "AXFocusedWindow") }
                && unsafe { CFEqual(focused.as_ptr(), window.as_ptr()) } != 0
                && let Ok(current) = self.focused_window(pid, title)
                && expected_id.is_none_or(|id| id == current.window_id)
                && let Some(front) = self.get_frontmost_app()?
                && front.pid == pid
            {
                let frame = (current.window_id, current.bounds);
                if previous == Some(frame) {
                    return Ok(front);
                }
                Some(frame)
            } else {
                None
            };
            previous = frame;
            if Instant::now() >= deadline {
                return Err(PlatformError::WindowNotConfirmed);
            }
            thread::sleep(Duration::from_millis(30));
        }
    }

    fn wait_for_expanded_window(&self, pid: u32, focus_deadline: Instant) {
        let deadline = focus_deadline.min(Instant::now() + Duration::from_millis(650));
        let Some(ax_app) = CfOwned::new(unsafe { AXUIElementCreateApplication(pid as i32) }) else {
            return;
        };
        unsafe { AXUIElementSetMessagingTimeout(ax_app.as_ptr(), 0.1) };
        // WindowServer can show an intermediate frame after the application becomes frontmost.
        // Compare against the current AX window before treating the animation as finished.
        while Instant::now() < deadline {
            if let Ok(windows) = self.query_windows(true)
                && let Some(window) = windows.iter().find(|window| window.pid == pid)
                && !looks_like_stage_manager_thumbnail(window.bounds)
                && let Some(ax_window) = ax_preferred_window(ax_app.as_ptr())
            {
                let bounds = unsafe { ax_get_bounds(ax_window.as_ptr()) };
                if rects_within_tolerance(window.bounds, bounds, WINDOW_BOUNDS_TOLERANCE) {
                    return;
                }
            }
            thread::sleep(Duration::from_millis(35));
        }
    }

    fn read_raw_ui_tree_for_identity(
        &self,
        target: AppIdentity,
        expected_title: Option<&str>,
        max_depth: usize,
        max_nodes: usize,
    ) -> Result<RawUiTreeCapture, PlatformError> {
        let ax_app = CfOwned::new(unsafe { AXUIElementCreateApplication(target.pid as i32) })
            .ok_or_else(|| {
                PlatformError::OsError(format!(
                    "AXUIElementCreateApplication failed for pid {}",
                    target.pid
                ))
            })?;
        unsafe { AXUIElementSetMessagingTimeout(ax_app.as_ptr(), 1.5) };

        // Prefer focused window, then main window, then first AXWindows item, then app element.
        let root_window = if let Some(title) = expected_title {
            Some(ax_confirm_window_title(ax_app.as_ptr(), title)?)
        } else {
            ax_preferred_window(ax_app.as_ptr())
        };

        let scan_depth = identity_scan_depth(max_depth);
        let mut visit_budget = max_nodes.saturating_mul(25).max(3000);
        let mut raw_truncated = false;
        let is_finder = target.bundle_id.as_deref() == Some("com.apple.finder");
        let (window_title, window_bounds, roots) = if let Some(win) = root_window {
            let title = unsafe { ax_get_string(win.as_ptr(), "AXTitle") };
            let wb = unsafe { ax_get_bounds(win.as_ptr()) };
            let bounds = (!wb.is_empty()).then_some(wb);
            let node = unsafe {
                walk_ax_element(
                    win.as_ptr(),
                    is_finder,
                    0,
                    scan_depth,
                    &mut visit_budget,
                    &mut raw_truncated,
                )
            };
            if let Some(expected) = expected_title {
                let current = ax_confirm_window_title(ax_app.as_ptr(), expected)?;
                if title.as_deref() != Some(expected)
                    || unsafe { CFEqual(win.as_ptr(), current.as_ptr()) } == 0
                    || unsafe { ax_get_string(win.as_ptr(), "AXTitle") }.as_deref()
                        != Some(expected)
                {
                    return Err(PlatformError::WindowNotConfirmed);
                }
                let current_bounds = unsafe { ax_get_bounds(current.as_ptr()) };
                if bounds.is_some_and(|before| {
                    current_bounds.is_empty()
                        || !rects_within_tolerance(before, current_bounds, WINDOW_BOUNDS_TOLERANCE)
                }) {
                    return Err(PlatformError::WindowNotConfirmed);
                }
            }
            (title, bounds, node.into_iter().collect::<Vec<_>>())
        } else {
            let title = unsafe { ax_get_string(ax_app.as_ptr(), "AXTitle") };
            let node = unsafe {
                walk_ax_element(
                    ax_app.as_ptr(),
                    is_finder,
                    0,
                    scan_depth,
                    &mut visit_budget,
                    &mut raw_truncated,
                )
            };
            (title, None, node.into_iter().collect::<Vec<_>>())
        };

        Ok(RawUiTreeCapture {
            app_name: target.name,
            pid: target.pid,
            bundle_id: target.bundle_id,
            window_title,
            window_bounds,
            roots,
            raw_truncated,
        })
    }

    fn confirmed_screenshot_window(
        &self,
        pid: u32,
        title: &str,
    ) -> Result<WindowInfo, PlatformError> {
        let ax_app = CfOwned::new(unsafe { AXUIElementCreateApplication(pid as i32) })
            .ok_or(PlatformError::WindowNotConfirmed)?;
        unsafe { AXUIElementSetMessagingTimeout(ax_app.as_ptr(), 1.5) };
        let window = ax_confirm_window_title(ax_app.as_ptr(), title)?;
        let bounds = unsafe { ax_get_bounds(window.as_ptr()) };
        let windows = self.list_windows()?;
        let mut matches = windows.into_iter().filter(|window| {
            window.pid == pid
                && window.window_id != 0
                && !window.is_minimized
                && !window.is_stage_manager_thumbnail
                && window.title == title
                && !bounds.is_empty()
                && rects_within_tolerance(window.bounds, bounds, WINDOW_BOUNDS_TOLERANCE)
        });
        let matched = matches.next().ok_or(PlatformError::WindowNotConfirmed)?;
        if matches.next().is_some() {
            return Err(PlatformError::WindowNotConfirmed);
        }
        Ok(matched)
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
        clear_flags: bool,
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

        if clear_flags {
            unsafe { CGEventSetFlags(ev.as_ptr(), 0) };
        }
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
            CGEventSetFlags(down.as_ptr(), 0);
            CGEventSetFlags(up.as_ptr(), 0);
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
        // Primary path (live, zero RunLoop cache): Accessibility focused application PID,
        // enriched via per-PID `NSRunningApplication` for canonical `localizedName` + `bundle_id`.
        if unsafe { AXIsProcessTrusted() }
            && let Some(sys) = CfOwned::new(unsafe { AXUIElementCreateSystemWide() })
            && let Some(focused) = unsafe { ax_copy_attr(sys.as_ptr(), "AXFocusedApplication") }
        {
            let mut pid: i32 = 0;
            let err = unsafe { AXUIElementGetPid(focused.as_ptr(), &raw mut pid) };
            if err == K_AX_ERROR_SUCCESS && pid > 0 {
                let pid_u32 = pid as u32;
                if let Some(info) = ns_running_app_for_pid(pid_u32) {
                    return Ok(Some(info.to_identity()));
                }
                if let Some(name) = unsafe { ax_get_string(focused.as_ptr(), "AXTitle") }
                    && !name.trim().is_empty()
                {
                    return Ok(Some(AppIdentity {
                        name,
                        pid: pid_u32,
                        bundle_name: None,
                        bundle_id: None,
                    }));
                }
            }
        }

        // Permission-free live fallback: top layer-0 onscreen window in front-to-back Z-order,
        // enriched via per-PID `NSRunningApplication`.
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
            if owner.trim().is_empty() || is_internal_compositor_owner(&owner) {
                continue;
            }
            let pid = unsafe { cf_number_to_i64(cf_dict_get(dict, "kCGWindowOwnerPID")) }
                .unwrap_or(0) as u32;
            if let Some(info) = ns_running_app_for_pid(pid) {
                return Ok(Some(info.to_identity()));
            }
            return Ok(Some(AppIdentity {
                name: owner,
                pid,
                bundle_name: None,
                bundle_id: None,
            }));
        }
        Ok(None)
    }

    fn is_target_frontmost(&self, target_app: &str) -> Result<bool, PlatformError> {
        let Some(front) = self.get_frontmost_app()? else {
            return Ok(false);
        };
        if front.matches_query(target_app) {
            return Ok(true);
        }
        if let Some(resolved) = self.find_running_app(target_app)? {
            return Ok(resolved.pid == front.pid);
        }
        Ok(false)
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>, PlatformError> {
        self.query_windows(true)
    }

    fn focus_pid(&self, pid: u32) -> Result<AppIdentity, PlatformError> {
        self.activate_and_verify_pid(pid)
    }

    fn focus_window(&self, app_name: &str, title: &str) -> Result<AppIdentity, PlatformError> {
        self.require_accessibility()?;
        let target = self
            .find_running_app(app_name)?
            .ok_or(PlatformError::WindowNotConfirmed)?;
        self.raise_verified_window(target.pid, title, None)
    }

    fn restore_window(
        &self,
        pid: u32,
        bundle_id: Option<&str>,
        window_id: u32,
        title: &str,
    ) -> Result<(), PlatformError> {
        self.require_accessibility()?;
        let app = ns_running_app_for_pid(pid).ok_or(PlatformError::WindowNotConfirmed)?;
        if bundle_id.is_some_and(|id| app.bundle_id.as_deref() != Some(id)) {
            return Err(PlatformError::WindowNotConfirmed);
        }
        let windows = self.query_windows(false)?;
        if !windows.iter().any(|window| {
            window.pid == pid
                && window.window_id == window_id
                && (window.title.is_empty() || window.title == title)
        }) {
            return Err(PlatformError::WindowNotConfirmed);
        }
        self.raise_verified_window(pid, title, Some(window_id))?;
        Ok(())
    }

    fn focused_window(&self, pid: u32, title: &str) -> Result<WindowInfo, PlatformError> {
        self.require_accessibility()?;
        let ax_app = CfOwned::new(unsafe { AXUIElementCreateApplication(pid as i32) })
            .ok_or(PlatformError::WindowNotConfirmed)?;
        unsafe { AXUIElementSetMessagingTimeout(ax_app.as_ptr(), 0.15) };
        let focused = unsafe { ax_copy_attr(ax_app.as_ptr(), "AXFocusedWindow") }
            .filter(|window| {
                unsafe { ax_get_string(window.as_ptr(), "AXTitle") }.as_deref() == Some(title)
            })
            .ok_or(PlatformError::WindowNotConfirmed)?;
        let expected = ax_unique_window(ax_app.as_ptr(), title)?;
        if unsafe { CFEqual(expected.as_ptr(), focused.as_ptr()) } == 0 {
            return Err(PlatformError::WindowNotConfirmed);
        }
        let bounds = unsafe { ax_get_bounds(focused.as_ptr()) };
        let mut matches = self.list_windows()?.into_iter().filter(|window| {
            window.pid == pid
                && window.window_id != 0
                && !window.is_minimized
                && !window.is_stage_manager_thumbnail
                && (window.title.is_empty() || window.title == title)
                && !bounds.is_empty()
                && rects_within_tolerance(window.bounds, bounds, WINDOW_BOUNDS_TOLERANCE)
        });
        let window = matches.next().ok_or(PlatformError::WindowNotConfirmed)?;
        if matches.next().is_some() || !window.is_frontmost {
            return Err(PlatformError::WindowNotConfirmed);
        }
        Ok(window)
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

        // Fast native path: activate directly by PID via NSRunningApplication + AXRaise
        // (supports localized names like "计算器", English bundle names like "Calculator",
        // and bundle IDs like "com.apple.calculator" with zero AppleScript dependency).
        if let Some(running) = self.find_running_app(trimmed)? {
            return self.activate_and_verify_pid(running.pid);
        }

        if !launch_if_closed {
            return Err(PlatformError::NotFound(format!(
                "Application '{trimmed}' is not currently running. Set `launch_if_closed: true` to launch it."
            )));
        }

        let is_bundle_id = trimmed.contains('.') && !trimmed.contains(' ');
        let mut cmd = Command::new("/usr/bin/open");
        if is_bundle_id {
            cmd.args(["-b", trimmed]);
        } else {
            cmd.args(["-a", trimmed]);
        }
        let output = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| PlatformError::OsError(format!("Failed to run `/usr/bin/open`: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(PlatformError::NotFound(format!(
                "Failed to launch application '{trimmed}': {stderr}"
            )));
        }

        // Poll until the newly launched app appears in live OS process/window lists, then activate & verify focus.
        let launch_deadline = Instant::now() + Duration::from_millis(3000);
        while Instant::now() < launch_deadline {
            if let Some(launched) = self.find_running_app(trimmed)? {
                return self.activate_and_verify_pid(launched.pid);
            }
            thread::sleep(Duration::from_millis(50));
        }

        Err(PlatformError::OsError(format!(
            "Launched '{trimmed}', but the application process did not appear within 3.0s."
        )))
    }

    fn read_raw_ui_tree(
        &self,
        app_name: Option<&str>,
        window_title: Option<&str>,
        max_depth: usize,
        max_nodes: usize,
    ) -> Result<RawUiTreeCapture, PlatformError> {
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

        self.read_raw_ui_tree_for_identity(target, window_title, max_depth, max_nodes)
    }

    fn read_raw_ui_tree_for_pid(
        &self,
        pid: u32,
        max_depth: usize,
        max_nodes: usize,
    ) -> Result<RawUiTreeCapture, PlatformError> {
        self.require_accessibility()?;

        let target = if let Some(info) = ns_running_app_for_pid(pid) {
            info.to_identity()
        } else if let Some(front) = self.get_frontmost_app()?
            && front.pid == pid
        {
            front
        } else if let Some(win) = self
            .query_windows(false)?
            .into_iter()
            .find(|w| w.pid == pid)
        {
            AppIdentity {
                name: win.app_name,
                pid,
                bundle_name: None,
                bundle_id: None,
            }
        } else {
            return Err(PlatformError::NotFound(format!(
                "No running macOS application found with pid {pid}"
            )));
        };

        self.read_raw_ui_tree_for_identity(target, None, max_depth, max_nodes)
    }

    fn hit_test_point(&self, point: Point) -> Result<PointHitResult, PlatformError> {
        self.require_accessibility()?;
        let sys = CfOwned::new(unsafe { AXUIElementCreateSystemWide() }).ok_or_else(|| {
            PlatformError::OsError("AXUIElementCreateSystemWide failed".to_string())
        })?;
        unsafe { AXUIElementSetMessagingTimeout(sys.as_ptr(), 0.5) };

        let mut hit_ptr: AXUIElementRef = std::ptr::null();
        let err = unsafe {
            AXUIElementCopyElementAtPosition(
                sys.as_ptr(),
                point.x as f32,
                point.y as f32,
                &raw mut hit_ptr,
            )
        };
        match err {
            K_AX_ERROR_SUCCESS => {}
            K_AX_ERROR_NO_VALUE => return Ok(PointHitResult::NoElement),
            K_AX_ERROR_API_DISABLED => {
                return Err(PlatformError::PermissionDenied(
                    "Accessibility API is disabled while hit-testing point.".to_string(),
                ));
            }
            K_AX_ERROR_NOT_IMPLEMENTED | K_AX_ERROR_ATTRIBUTE_UNSUPPORTED => {
                return Ok(PointHitResult::Unsupported);
            }
            other => {
                return Err(PlatformError::OsError(format!(
                    "AXUIElementCopyElementAtPosition failed (AXError={other})"
                )));
            }
        }
        let Some(hit) = CfOwned::new(hit_ptr) else {
            return Ok(PointHitResult::NoElement);
        };

        let mut pid: i32 = 0;
        let pid_err = unsafe { AXUIElementGetPid(hit.as_ptr(), &raw mut pid) };
        if pid_err == K_AX_ERROR_API_DISABLED {
            return Err(PlatformError::PermissionDenied(
                "Accessibility API is disabled while reading hit element PID.".to_string(),
            ));
        }
        if pid_err != K_AX_ERROR_SUCCESS || pid <= 0 {
            return Err(PlatformError::OsError(format!(
                "AXUIElementGetPid failed for hit element (AXError={pid_err}, pid={pid})"
            )));
        }

        let role = unsafe { ax_get_string(hit.as_ptr(), "AXRole") };
        let finder_image = role.as_deref() == Some("AXImage")
            && ns_running_app_for_pid(pid as u32)
                .is_some_and(|app| app.bundle_id.as_deref() == Some("com.apple.finder"));
        let (subrole, identifier) = ax_control_identity(hit.as_ptr(), finder_image);
        let title = unsafe { ax_control_title(hit.as_ptr()) }
            .or_else(|| unsafe { ax_get_string(hit.as_ptr(), "AXDescription") })
            .or_else(|| {
                if role.as_deref() == Some("AXStaticText") {
                    unsafe { ax_get_string(hit.as_ptr(), "AXValue") }
                } else {
                    None
                }
            });
        let raw_bounds = unsafe { ax_get_bounds(hit.as_ptr()) };
        let bounds = (!raw_bounds.is_empty()).then_some(raw_bounds);

        Ok(PointHitResult::Hit(PointHitInfo {
            pid: pid as u32,
            role,
            subrole,
            identifier,
            title,
            bounds,
        }))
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

        let mut confirmed_window = None;
        let (origin, logical_width, logical_height, fallback_scale, warning) = match target {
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
                    None,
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
                (
                    Point::new(rect.x, rect.y),
                    rect.width,
                    rect.height,
                    scale,
                    None,
                )
            }
            ScreenshotTarget::AppWindow {
                app_name,
                window_title,
            } => {
                // Resolve via live PID lookup first so English names like "Calculator" or "TextEdit"
                // match localized macOS windows ("计算器" / "文本编辑") by PID.
                let resolved_pid = self.find_running_app(&app_name)?.map(|a| a.pid);
                let windows;
                let win = if let Some(title) = window_title {
                    self.require_accessibility()?;
                    let pid = resolved_pid.ok_or(PlatformError::WindowNotConfirmed)?;
                    let matched = self.confirmed_screenshot_window(pid, &title)?;
                    &confirmed_window.insert((title, matched)).1
                } else {
                    let q = app_name.trim().to_lowercase();
                    windows = self.list_windows()?;
                    let mut candidates: Vec<&WindowInfo> = windows
                        .iter()
                        .filter(|w| Some(w.pid) == resolved_pid)
                        .collect();
                    if candidates.is_empty() {
                        candidates = windows
                            .iter()
                            .filter(|w| w.app_name.to_lowercase() == q)
                            .collect();
                    }
                    if candidates.is_empty() {
                        candidates = windows
                            .iter()
                            .filter(|w| w.app_name.to_lowercase().contains(&q))
                            .collect();
                    }
                    select_best_window_index(&candidates)
                        .map(|idx| candidates[idx])
                        .ok_or_else(|| {
                            PlatformError::NotFound(format!(
                                "No visible onscreen window found for application '{app_name}'"
                            ))
                        })?
                };

                let center = win.bounds.center();
                let scale = displays
                    .iter()
                    .find(|d| d.bounds().contains(center))
                    .map(|d| d.scale_factor)
                    .unwrap_or(primary.scale_factor);
                let warning = if win.is_stage_manager_thumbnail
                    || (!win.is_frontmost && looks_like_stage_manager_thumbnail(win.bounds))
                {
                    Some(format!(
                        "Captured window for '{}' ({:.0}x{:.0} at {:.0},{:.0}) appears to be a minimized macOS Stage Manager left-strip thumbnail. Call `focus_app` first to expand it to full size.",
                        win.app_name,
                        win.bounds.width,
                        win.bounds.height,
                        win.bounds.x,
                        win.bounds.y
                    ))
                } else {
                    None
                };
                cmd.arg("-o").arg("-l").arg(win.window_id.to_string());
                (
                    Point::new(win.bounds.x, win.bounds.y),
                    win.bounds.width,
                    win.bounds.height,
                    scale,
                    warning,
                )
            }
        };

        cmd.arg(&tmp_path);
        let output = cmd.output().map_err(|e| {
            PlatformError::OsError(format!("Failed to invoke /usr/sbin/screencapture: {e}"))
        })?;
        if let Some((title, expected)) = confirmed_window {
            let current = self.confirmed_screenshot_window(expected.pid, &title)?;
            if current.window_id != expected.window_id || current.bounds != expected.bounds {
                return Err(PlatformError::WindowNotConfirmed);
            }
        }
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
            warning,
        })
    }

    fn mouse_move(&self, x: f64, y: f64) -> Result<(), PlatformError> {
        self.require_accessibility()?;
        self.post_mouse_event(
            K_CG_EVENT_MOUSE_MOVED,
            Point::new(x, y),
            K_CG_MOUSE_BUTTON_LEFT,
            None,
            false,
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
        self.post_mouse_event(
            K_CG_EVENT_MOUSE_MOVED,
            pt,
            K_CG_MOUSE_BUTTON_LEFT,
            None,
            true,
        )?;
        thread::sleep(Duration::from_millis(8));

        let count = clicks.clamp(1, 3);
        for click_index in 1..=count {
            self.post_mouse_event(down_type, pt, cg_btn, Some(i64::from(click_index)), true)?;
            thread::sleep(Duration::from_millis(10));
            self.post_mouse_event(up_type, pt, cg_btn, Some(i64::from(click_index)), true)?;
            if click_index < count {
                thread::sleep(Duration::from_millis(35));
            }
        }
        Ok(())
    }

    fn mouse_drag(&self, start: Point, end: Point) -> Result<(), PlatformError> {
        self.require_accessibility()?;
        self.post_mouse_event(
            K_CG_EVENT_MOUSE_MOVED,
            start,
            K_CG_MOUSE_BUTTON_LEFT,
            None,
            true,
        )?;
        thread::sleep(Duration::from_millis(10));
        self.post_mouse_event(
            K_CG_EVENT_LEFT_MOUSE_DOWN,
            start,
            K_CG_MOUSE_BUTTON_LEFT,
            Some(1),
            true,
        )?;
        thread::sleep(Duration::from_millis(15));

        let distance = (end.x - start.x).hypot(end.y - start.y);
        let steps = ((distance / 24.0).round() as usize).clamp(8, 28);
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
                true,
            )?;
            thread::sleep(Duration::from_millis(8));
        }

        self.post_mouse_event(
            K_CG_EVENT_LEFT_MOUSE_UP,
            end,
            K_CG_MOUSE_BUTTON_LEFT,
            Some(1),
            true,
        )
    }

    fn scroll(
        &self,
        point: Point,
        delta_x: i32,
        delta_y: i32,
        mut before_event: Option<&mut dyn FnMut() -> bool>,
    ) -> Result<(), PlatformError> {
        self.require_accessibility()?;
        self.post_mouse_event(
            K_CG_EVENT_MOUSE_MOVED,
            point,
            K_CG_MOUSE_BUTTON_LEFT,
            None,
            false,
        )?;
        thread::sleep(Duration::from_millis(10));

        let steps = split_scroll_deltas(delta_x, delta_y);
        if steps.is_empty() {
            return Ok(());
        }

        let src = self.event_source();
        let src_ptr = src.as_ref().map_or(std::ptr::null(), CfOwned::as_ptr);
        for (idx, (sx, sy)) in steps.iter().enumerate() {
            let ev = CgEventOwned::new(unsafe {
                CGEventCreateScrollWheelEvent2(
                    src_ptr,
                    K_CG_SCROLL_EVENT_UNIT_PIXEL,
                    2,
                    *sy,
                    *sx,
                    0,
                )
            })
            .ok_or_else(|| {
                PlatformError::OsError("CGEventCreateScrollWheelEvent2 failed".to_string())
            })?;
            if before_event.as_mut().is_some_and(|check| !check()) {
                break;
            }
            unsafe { CGEventPost(K_CG_HID_EVENT_TAP, ev.as_ptr()) };
            if idx + 1 < steps.len() {
                thread::sleep(Duration::from_millis(6));
            }
        }
        Ok(())
    }

    fn type_text_direct(&self, chars: &mut dyn Iterator<Item = char>) -> Result<(), PlatformError> {
        self.require_accessibility()?;
        for ch in chars {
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

    fn check_keyboard_access(&self) -> Result<(), PlatformError> {
        self.require_accessibility()
    }

    fn clipboard_get_text(&self) -> Result<Option<String>, PlatformError> {
        let _pool = AutoreleasePool::push();
        let board =
            unsafe { msg_send_0_id(objc_class(c"NSPasteboard"), objc_sel(c"generalPasteboard")) };
        let before = unsafe { msg_send_0_isize(board, objc_sel(c"changeCount")) };
        let items = unsafe { msg_send_0_id(board, objc_sel(c"pasteboardItems")) };
        if items.is_null() {
            return Err(PlatformError::OsError(
                "Cannot inspect clipboard items".into(),
            ));
        }
        let count = unsafe { msg_send_0_isize(items, objc_sel(c"count")) };
        let text = if count == 0 {
            None
        } else {
            let first = unsafe { msg_send_0_id(items, objc_sel(c"firstObject")) };
            let types = unsafe { msg_send_0_id(first, objc_sel(c"types")) };
            if count != 1 || unsafe { msg_send_0_isize(types, objc_sel(c"count")) } != 1 {
                return Err(PlatformError::ClipboardUnsupported);
            }
            let kind = unsafe { ns_string_to_rust(msg_send_0_id(types, objc_sel(c"firstObject"))) };
            if kind.as_deref() != Some("public.utf8-plain-text") {
                return Err(PlatformError::ClipboardUnsupported);
            }
            Some(
                arboard::Clipboard::new()
                    .and_then(|mut cb| cb.get_text())
                    .map_err(|_| {
                        PlatformError::OsError("Cannot back up clipboard contents as text".into())
                    })?,
            )
        };
        if unsafe { msg_send_0_isize(board, objc_sel(c"changeCount")) } != before {
            return Err(PlatformError::OsError(
                "Clipboard changed while it was being read".into(),
            ));
        }
        Ok(text)
    }

    fn clipboard_set_text(&self, text: &str) -> Result<(), PlatformError> {
        arboard::Clipboard::new()
            .and_then(|mut cb| cb.set_text(text))
            .map_err(|_| PlatformError::OsError("Cannot write clipboard text".into()))
    }

    fn clipboard_clear(&self) -> Result<(), PlatformError> {
        arboard::Clipboard::new()
            .and_then(|mut cb| cb.clear())
            .map_err(|_| PlatformError::OsError("Cannot clear temporary clipboard text".into()))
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
